#define WIN32_LEAN_AND_MEAN
#include <windows.h>

#include <cstdint>
#include <climits>
#include <cstdio>
#include <cstring>
#include <cwchar>
#include <cassert>
#include <thread>

constexpr DWORD completed = 0x4f43544f;
constexpr SIZE_T mapping_bytes = sizeof("parent mapping") - 1;
// The fixed tuple adds at most 64 encoded metadata bytes to the payload.
constexpr uint64_t max_message_bytes = 262529 + 64;
struct Offer
{
    uintptr_t sequence;
    uintptr_t source;
    DWORD operation;
    DWORD reserved;
};
struct Response
{
    uintptr_t sequence;
    uintptr_t target;
    DWORD error;
    DWORD reserved;
};
static HANDLE requests = nullptr, replies = nullptr, inherited = nullptr;
static DWORD parent_pid = 0;
static uintptr_t next_sequence = 1;
static Offer exported{};
static Offer previous_offer{};
static unsigned duplicate_probe = 0;
static bool invalid_ticket = false;
static HANDLE runtime_destination = nullptr, runtime_alias = nullptr, retired_bootstrap = nullptr;
static thread_local bool capture_destination = false, bind_runtime_receiver = false;
static uintptr_t runtime_receipt = 0, runtime_bootstrap = 0, requested_after = 0;
static HANDLE runtime_callback = nullptr;
static bool runtime_ready = false;
static bool partial_write = false;
static SRWLOCK transaction_lock = SRWLOCK_INIT;
static thread_local uintptr_t expected_receipt = 0;
static struct
{
    uintptr_t id = 0;
    HANDLE receiver = nullptr;
    HANDLE receiver_alias = nullptr;
    DWORD receiver_thread = 0;
    HANDLE pending[4]{};
    DWORD operations[4]{};
    unsigned required = 0, accepted = 0, claimed = 0;
    OVERLAPPED *partial_read = nullptr;
    bool partial_cancelled = false, partial_completed = false, partial_returned = false, partial_verified = false;
    bool active = false;
} transaction;

struct TransactionLock
{
    TransactionLock() { AcquireSRWLockExclusive(&transaction_lock); }
    ~TransactionLock() { ReleaseSRWLockExclusive(&transaction_lock); }
};

static bool fetch_fault(const char *name)
{
    char value[16]{};
    const DWORD length = GetEnvironmentVariableA("VOLTEIA_FETCH_FAULT", value, sizeof(value));
    return length && length < sizeof(value) && std::strcmp(value, name) == 0;
}

extern "C" uintptr_t begin_ipc_receipt(unsigned required)
{
    TransactionLock guard;
    if (transaction.active || (required != 1 && required != 3 && required != 4) || transaction.id == UINTPTR_MAX / 8)
        return 0;
    ++transaction.id;
    transaction.receiver = nullptr;
    transaction.receiver_thread = 0;
    transaction.required = required;
    transaction.accepted = transaction.claimed = 0;
    transaction.partial_read = nullptr;
    transaction.partial_cancelled = transaction.partial_completed = transaction.partial_returned = transaction.partial_verified = false;
    transaction.active = true;
    return transaction.id;
}

extern "C" void expect_ipc_receipt(uintptr_t id)
{
    expected_receipt = id;
}

static uintptr_t retain_ipc_export(uintptr_t id, HANDLE handle, DWORD operation)
{
    TransactionLock guard;
    DWORD flags = 0;
    bool valid = transaction.active && transaction.id == id && !transaction.claimed &&
                 transaction.accepted < transaction.required &&
                 GetHandleInformation(handle, &flags) && !(flags & HANDLE_FLAG_INHERIT);
    for (HANDLE pending : transaction.pending)
        valid = valid && (!pending || !CompareObjectHandles(handle, pending));
    if (!valid)
    {
        SetLastError(ERROR_INVALID_HANDLE);
        return 0;
    }
    const unsigned slot = transaction.accepted++;
    transaction.pending[slot] = handle;
    transaction.operations[slot] = operation;
    return id * 8 + slot + 1;
}

extern "C" bool bind_ipc_receipt(uintptr_t receiver)
{
    if (!expected_receipt)
        return true;
    TransactionLock guard;
    if (!transaction.active || transaction.id != expected_receipt || transaction.receiver || !receiver)
    {
        SetLastError(ERROR_INVALID_HANDLE);
        return false;
    }
    HANDLE alias = nullptr;
    if (!DuplicateHandle(GetCurrentProcess(), reinterpret_cast<HANDLE>(receiver), GetCurrentProcess(),
                         &alias, 0, FALSE, DUPLICATE_SAME_ACCESS))
        return false;
    transaction.receiver = reinterpret_cast<HANDLE>(receiver);
    transaction.receiver_alias = alias;
    transaction.receiver_thread = GetCurrentThreadId();
    return true;
}

extern "C" int claim_ipc_exports(uintptr_t receiver, DWORD target, uintptr_t *tickets,
                                   const DWORD *operations, const uint64_t *lengths, size_t count)
{
    if (!expected_receipt)
        return 0;
    TransactionLock guard;
    bool valid = transaction.active && transaction.id == expected_receipt &&
                 transaction.receiver == reinterpret_cast<HANDLE>(receiver) &&
                 transaction.receiver_thread == GetCurrentThreadId() &&
                 CompareObjectHandles(transaction.receiver_alias, reinterpret_cast<HANDLE>(receiver)) &&
                 target == GetCurrentProcessId() &&
                 transaction.accepted == transaction.required && !transaction.claimed &&
                 count == transaction.required;
    unsigned indices[4]{};
    for (size_t i = 0; valid && i < count; ++i)
    {
        const uintptr_t slot = tickets[i] & 7;
        valid = tickets[i] / 8 == transaction.id && slot > 0 && slot <= transaction.accepted;
        if (!valid)
            break;
        indices[i] = static_cast<unsigned>(slot - 1);
        valid = transaction.pending[indices[i]] && transaction.operations[indices[i]] == operations[i];
        valid = valid && (operations[i] == 2 ? lengths[i] == mapping_bytes : lengths[i] <= max_message_bytes);
        for (size_t j = 0; j < i; ++j)
            valid = valid && indices[i] != indices[j];
    }
    if (!valid)
    {
        std::printf("broker_receipt_refused transaction=%llu expected=%llu receiver=%d target=%d accepted=%u required=%u count=%zu\n",
                    static_cast<unsigned long long>(transaction.id), static_cast<unsigned long long>(expected_receipt),
                    transaction.receiver == reinterpret_cast<HANDLE>(receiver), target == GetCurrentProcessId(),
                    transaction.accepted, transaction.required, count);
        for (size_t i = 0; i < count && i < 4; ++i)
            std::printf("broker_receipt_item ticket=%llu operation=%lu bytes=%llu\n",
                        static_cast<unsigned long long>(tickets[i]), operations[i],
                        static_cast<unsigned long long>(lengths[i]));
        SetLastError(ERROR_INVALID_HANDLE);
        return -1;
    }
    // The receiver takes ownership before constructing any Rust handle wrappers.
    for (size_t i = 0; i < count; ++i)
    {
        tickets[i] = reinterpret_cast<uintptr_t>(transaction.pending[indices[i]]);
        if (transaction.id == runtime_receipt && operations[i] == 3)
            runtime_callback = transaction.pending[indices[i]];
        transaction.pending[indices[i]] = nullptr;
    }
    transaction.claimed = static_cast<unsigned>(count);
    std::printf("broker_parent_receipt=%llu handles=%zu verified=true\n",
                static_cast<unsigned long long>(transaction.id), count);
    return 1;
}

extern "C" unsigned end_ipc_receipt(uintptr_t id)
{
    TransactionLock guard;
    if (!transaction.active || transaction.id != id)
        return UINT_MAX;
    transaction.active = false;
    unsigned closed = 0;
    bool valid = true;
    if (transaction.receiver_alias)
    {
        valid = CloseHandle(transaction.receiver_alias) != 0;
        transaction.receiver_alias = nullptr;
    }
    for (HANDLE &handle : transaction.pending)
    {
        if (handle)
        {
            valid = CloseHandle(handle) && valid;
            handle = nullptr;
            ++closed;
        }
    }
    valid = valid && closed + transaction.claimed == transaction.accepted;
    std::printf("broker_cleanup accepted=%u claimed=%u closed=%u verified=%d\n",
                transaction.accepted, transaction.claimed, closed, valid);
    return valid ? closed : UINT_MAX;
}

static bool owns_ipc_receipt(uintptr_t bootstrap)
{
    return bootstrap && transaction.active &&
        (transaction.id == bootstrap ||
         (runtime_bootstrap == bootstrap && transaction.id == runtime_receipt));
}

extern "C" uintptr_t launch_ipc_receipt(uintptr_t bootstrap)
{
    TransactionLock guard;
    return owns_ipc_receipt(bootstrap) ? transaction.id : 0;
}

static bool cancel_partial_read()
{
    DWORD bytes = 0;
    if (GetOverlappedResult(transaction.receiver_alias, transaction.partial_read, &bytes, FALSE) ||
        GetLastError() != ERROR_IO_INCOMPLETE ||
        !CancelIoEx(transaction.receiver_alias, transaction.partial_read))
        return false;
    transaction.partial_cancelled = true;
    std::printf("broker_partial_cancel receipt=%llu pending=true exact_operation=true\n",
                static_cast<unsigned long long>(transaction.id));
    return true;
}

extern "C" bool cancel_ipc_receipt(uintptr_t bootstrap)
{
    TransactionLock guard;
    if (!owns_ipc_receipt(bootstrap))
        return false;
    if (fetch_fault("partial-timeout") && transaction.partial_read && !transaction.partial_cancelled)
    {
        const bool cancelled = cancel_partial_read();
        std::printf("broker_partial_cleanup_cancel=%d\n", cancelled);
        return cancelled;
    }
    return !transaction.receiver_alias || CancelIoEx(transaction.receiver_alias, nullptr) ||
           GetLastError() == ERROR_NOT_FOUND;
}

extern "C" void observe_ipc_pending_read(uintptr_t receiver, uintptr_t overlapped, size_t buffered)
{
    if (!expected_receipt || buffered != 4 || !(fetch_fault("partial") || fetch_fault("partial-timeout")))
        return;
    TransactionLock guard;
    if (expected_receipt != runtime_receipt)
        return;
    assert(transaction.active && transaction.id == expected_receipt &&
           transaction.receiver == reinterpret_cast<HANDLE>(receiver) &&
           transaction.receiver_thread == GetCurrentThreadId() &&
           CompareObjectHandles(transaction.receiver_alias, reinterpret_cast<HANDLE>(receiver)) &&
           !transaction.partial_read && overlapped);
    transaction.partial_read = reinterpret_cast<OVERLAPPED *>(overlapped);
    std::printf("broker_partial_pending receipt=%llu receiver=%p thread=%lu overlapped=%p buffered=%zu\n",
                static_cast<unsigned long long>(transaction.id), transaction.receiver,
                transaction.receiver_thread, static_cast<void *>(transaction.partial_read), buffered);
}

extern "C" void observe_ipc_read_completion(uintptr_t receiver, uintptr_t overlapped, bool aborted)
{
    if (!expected_receipt)
        return;
    TransactionLock guard;
    if (!transaction.partial_read || expected_receipt != runtime_receipt)
        return;
    std::printf("broker_partial_completion receipt=%llu aborted=%s cancelled=%s\n",
                static_cast<unsigned long long>(transaction.id), aborted ? "true" : "false",
                transaction.partial_cancelled ? "true" : "false");
    std::fflush(stdout);
    assert(transaction.active && transaction.id == expected_receipt &&
           transaction.receiver == reinterpret_cast<HANDLE>(receiver) &&
           transaction.receiver_thread == GetCurrentThreadId() &&
           transaction.partial_read == reinterpret_cast<OVERLAPPED *>(overlapped) &&
           transaction.partial_cancelled && aborted);
    transaction.partial_read = nullptr;
    transaction.partial_completed = true;
}

extern "C" bool observe_ipc_receive_return(uintptr_t receipt, bool failed)
{
    TransactionLock guard;
    if (!transaction.active || transaction.id != receipt || expected_receipt != receipt ||
        receipt != runtime_receipt || transaction.receiver_thread != GetCurrentThreadId() ||
        !transaction.partial_cancelled || !transaction.partial_completed || transaction.partial_returned || !failed)
        return false;
    transaction.partial_returned = true;
    std::printf("broker_partial_receive_return receipt=%llu failed=true\n",
                static_cast<unsigned long long>(receipt));
    return true;
}

extern "C" bool check_ipc_partial_cancel(uintptr_t bootstrap)
{
    TransactionLock guard;
    const bool completed = transaction.partial_cancelled && transaction.partial_completed && transaction.partial_returned;
    return owns_ipc_receipt(bootstrap) &&
           (transaction.partial_verified || (fetch_fault("partial-timeout") && completed)) &&
           transaction.accepted == 1 && !transaction.claimed;
}

extern "C" bool check_ipc_callback_drop(bool released)
{
    DWORD flags = 0;
    if (!runtime_callback)
        return false;
    if (!released)
        return GetHandleInformation(runtime_callback, &flags) != 0;
    if (GetHandleInformation(runtime_callback, &flags) || GetLastError() != ERROR_INVALID_HANDLE)
        return false;
    HANDLE fresh[1024]{};
    bool reused = false;
    for (HANDLE &handle : fresh)
    {
        handle = CreateEventW(nullptr, TRUE, FALSE, nullptr);
        if (!handle)
            break;
        if (handle == runtime_callback)
        {
            reused = true;
            break;
        }
    }
    bool valid = reused && end_ipc_receipt(runtime_receipt) == UINT_MAX;
    for (HANDLE handle : fresh)
        if (handle)
            valid = GetHandleInformation(handle, &flags) && CloseHandle(handle) && valid;
    runtime_callback = nullptr;
    std::printf("broker_typed_callback_drop released=true reused=%d valid=%d\n", reused, valid);
    return valid;
}

extern "C" void check_ipc_receipts()
{
    HANDLE receiver = CreateEventW(nullptr, TRUE, FALSE, nullptr);
    assert(receiver);
    const auto endpoint = reinterpret_cast<uintptr_t>(receiver);
    const DWORD pid = GetCurrentProcessId();
    const uintptr_t id = begin_ipc_receipt(4);
    assert(id && !begin_ipc_receipt(1));
    assert(launch_ipc_receipt(id) == id && !launch_ipc_receipt(id + 1));
    assert(!cancel_ipc_receipt(id + 1));
    expect_ipc_receipt(id);
    assert(bind_ipc_receipt(endpoint) && !bind_ipc_receipt(endpoint));
    uintptr_t original[4]{};
    for (unsigned i = 0; i < 4; ++i)
    {
        HANDLE handle = CreateEventW(nullptr, TRUE, FALSE, nullptr);
        assert(handle && retain_ipc_export(id, handle, 3) == id * 8 + i + 1);
        original[i] = reinterpret_cast<uintptr_t>(handle);
        if (i == 0)
        {
            HANDLE alias = nullptr;
            assert(DuplicateHandle(GetCurrentProcess(), handle, GetCurrentProcess(), &alias,
                                   0, FALSE, DUPLICATE_SAME_ACCESS));
            assert(!retain_ipc_export(id, alias, 3) && CloseHandle(alias));
        }
    }
    for (unsigned fault = 0; fault < 10; ++fault)
    {
        uintptr_t tickets[4]{id * 8 + 1, id * 8 + 2, id * 8 + 3, id * 8 + 4};
        DWORD operations[4]{3, 3, 3, 3};
        uint64_t lengths[4]{};
        size_t count = 4;
        if (fault == 0) tickets[3] += 8;
        if (fault == 1) tickets[3] = id * 8 + 7;
        if (fault == 2) tickets[3] = tickets[0];
        if (fault == 5) operations[3] = 2;
        if (fault == 6) lengths[3] = max_message_bytes + 1;
        if (fault == 7) count = 3;
        if (fault == 8) expect_ipc_receipt(id + 1);
        if (fault == 9) tickets[3] -= 8;
        uintptr_t before[4]{};
        for (unsigned i = 0; i < 4; ++i) before[i] = tickets[i];
        assert(claim_ipc_exports(endpoint + (fault == 4 ? 1 : 0), pid + (fault == 3 ? 1 : 0),
                                 tickets, operations, lengths, count) == -1);
        expect_ipc_receipt(id);
        for (unsigned i = 0; i < 4; ++i)
        {
            DWORD flags = 0;
            assert(tickets[i] == before[i] && GetHandleInformation(reinterpret_cast<HANDLE>(original[i]), &flags));
        }
    }
    assert(end_ipc_receipt(id + 1) == UINT_MAX);
    uintptr_t tickets[4]{id * 8 + 1, id * 8 + 2, id * 8 + 3, id * 8 + 4};
    DWORD operations[4]{3, 3, 3, 3};
    uint64_t lengths[4]{};
    std::thread wrong_thread([&] {
        expect_ipc_receipt(id);
        assert(claim_ipc_exports(endpoint, pid, tickets, operations, lengths, 4) == -1);
    });
    wrong_thread.join();
    assert(claim_ipc_exports(endpoint, pid, tickets, operations, lengths, 4) == 1);
    assert(claim_ipc_exports(endpoint, pid, tickets, operations, lengths, 4) == -1);
    HANDLE fresh[4]{};
    unsigned reused = 0;
    for (unsigned i = 0; i < 4; ++i)
        assert(tickets[i] == original[i] && CloseHandle(reinterpret_cast<HANDLE>(tickets[i])));
    for (HANDLE &handle : fresh)
    {
        handle = CreateEventW(nullptr, TRUE, FALSE, nullptr);
        assert(handle);
        for (uintptr_t old : original) reused += old == reinterpret_cast<uintptr_t>(handle);
    }
    assert(end_ipc_receipt(id) == 0);
    assert(!launch_ipc_receipt(id) && !cancel_ipc_receipt(id));
    for (HANDLE handle : fresh)
    {
        DWORD flags = 0;
        assert(GetHandleInformation(handle, &flags) && CloseHandle(handle));
    }
    for (unsigned race = 0; race < 18; ++race)
    {
        const uintptr_t current = begin_ipc_receipt(1);
        assert(current);
        HANDLE handle = CreateEventW(nullptr, TRUE, FALSE, nullptr);
        uintptr_t ticket = retain_ipc_export(current, handle, 3);
        assert(ticket);
        int claimed = -2;
        unsigned closed = UINT_MAX;
        const auto claim = [&] {
            expect_ipc_receipt(current);
            bind_ipc_receipt(endpoint);
            claimed = claim_ipc_exports(endpoint, pid, &ticket, operations, lengths, 1);
        };
        if (race == 0) { closed = end_ipc_receipt(current); claim(); }
        else if (race == 1) { claim(); closed = end_ipc_receipt(current); }
        else
        {
            HANDLE start = CreateEventW(nullptr, TRUE, FALSE, nullptr);
            assert(start);
            std::thread adopting([&] { assert(WaitForSingleObject(start, 1000) == WAIT_OBJECT_0); claim(); });
            std::thread cancelling([&] { assert(WaitForSingleObject(start, 1000) == WAIT_OBJECT_0); closed = end_ipc_receipt(current); });
            assert(SetEvent(start));
            adopting.join();
            cancelling.join();
            assert(CloseHandle(start));
        }
        assert((claimed == 1 && closed == 0) || (claimed == -1 && closed == 1));
        DWORD flags = 0;
        if (claimed == 1) assert(GetHandleInformation(handle, &flags) && CloseHandle(handle));
        HANDLE later = CreateEventW(nullptr, TRUE, FALSE, nullptr);
        assert(later && !retain_ipc_export(current, later, 3) && end_ipc_receipt(current) == UINT_MAX);
        assert(GetHandleInformation(later, &flags) && CloseHandle(later));
    }
    expect_ipc_receipt(0);
    assert(CloseHandle(receiver));
    std::printf("broker_receipt_tests invalid_sets=11 atomic_claim=true cancel_orders=2 races=16 fresh_handles=4 reused=%u verified=true\n", reused);
}

static bool read_until(HANDLE input, void *data, DWORD length, ULONGLONG deadline)
{
    for (;;)
    {
        DWORD available = 0, bytes = 0;
        if (GetTickCount64() >= deadline || !PeekNamedPipe(input, nullptr, 0, nullptr, &available, nullptr))
            return false;
        if (available >= length)
            return ReadFile(input, data, length, &bytes, nullptr) && bytes == length;
        Sleep(1);
    }
}

static bool write_value(HANDLE output, const void *data, DWORD length)
{
    DWORD bytes = 0;
    return WriteFile(output, data, length, &bytes, nullptr) && bytes == length;
}

extern "C" void remember_inherited_ipc(HANDLE pipe)
{
    inherited = pipe;
}

extern "C" void initialize_ipc_export(uintptr_t input, uintptr_t output, DWORD parent, bool combined, bool invalid)
{
    replies = reinterpret_cast<HANDLE>(input);
    requests = reinterpret_cast<HANDLE>(output);
    parent_pid = parent;
    duplicate_probe = combined ? 3u : 0u;
    invalid_ticket = invalid;
}

extern "C" bool ipc_export_target(uintptr_t pipe, DWORD parent)
{
    const HANDLE handle = reinterpret_cast<HANDLE>(pipe);
    if (!requests || parent != parent_pid || !handle || handle == INVALID_HANDLE_VALUE)
        return false;
    if (inherited && handle == inherited)
        return true;
    if (!runtime_alias || handle == runtime_alias || handle == retired_bootstrap)
        return false;
    // Strict Windows handle validation can raise for the closed-sender refusal case.
    __try
    {
        return CompareObjectHandles(handle, runtime_alias) != FALSE;
    }
    __except (GetExceptionCode() == EXCEPTION_INVALID_HANDLE ? EXCEPTION_EXECUTE_HANDLER : EXCEPTION_CONTINUE_SEARCH)
    {
        return false;
    }
}

extern "C" bool arm_ipc_destination()
{
    if (!requests || inherited || runtime_alias || capture_destination)
        return false;
    capture_destination = true;
    return true;
}

extern "C" bool capture_ipc_destination(uintptr_t pipe)
{
    if (!capture_destination)
        return true;
    capture_destination = false;
    DWORD owner = 0, flags = 0;
    const HANDLE handle = reinterpret_cast<HANDLE>(pipe);
    if (runtime_alias || inherited || !GetNamedPipeServerProcessId(handle, &owner) || owner != parent_pid)
    {
        SetLastError(ERROR_INVALID_HANDLE);
        return false;
    }
    if (!DuplicateHandle(GetCurrentProcess(), handle, GetCurrentProcess(), &runtime_alias,
                         0, FALSE, DUPLICATE_SAME_ACCESS))
        return false;
    const bool valid = GetHandleInformation(runtime_alias, &flags) && !(flags & HANDLE_FLAG_INHERIT) &&
                       CompareObjectHandles(handle, runtime_alias);
    if (!valid)
    {
        CloseHandle(runtime_alias);
        runtime_alias = nullptr;
        return false;
    }
    runtime_destination = handle;
    return true;
}

extern "C" bool check_ipc_destination()
{
    HANDLE event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
    if (!event)
        return false;
    const bool valid = runtime_alias && retired_bootstrap &&
        ipc_export_target(reinterpret_cast<uintptr_t>(runtime_destination), parent_pid) &&
        !ipc_export_target(0, parent_pid) &&
        !ipc_export_target(reinterpret_cast<uintptr_t>(retired_bootstrap), parent_pid) &&
        !ipc_export_target(reinterpret_cast<uintptr_t>(runtime_alias), parent_pid) &&
        !ipc_export_target(reinterpret_cast<uintptr_t>(runtime_destination), parent_pid + 1) &&
        !ipc_export_target(reinterpret_cast<uintptr_t>(event), parent_pid) &&
        !arm_ipc_destination();
    HANDLE clone = nullptr;
    const bool cloned = runtime_alias && DuplicateHandle(GetCurrentProcess(), runtime_alias,
        GetCurrentProcess(), &clone, 0, FALSE, DUPLICATE_SAME_ACCESS);
    const bool admitted = cloned && ipc_export_target(reinterpret_cast<uintptr_t>(clone), parent_pid) &&
        !ipc_export_target(reinterpret_cast<uintptr_t>(clone), parent_pid + 1);
    const bool clone_closed = cloned && CloseHandle(clone);
    const bool revoked = clone_closed && !ipc_export_target(reinterpret_cast<uintptr_t>(clone), parent_pid);
    const bool closed = CloseHandle(event) != 0;
    const bool verified = valid && admitted && revoked && closed;
    if (!verified)
        std::printf("broker_runtime_sender_failure valid=%d cloned=%d admitted=%d closed=%d revoked=%d retired_reuse=%d error=%lu\n",
                    valid, cloned, admitted, clone_closed, revoked, clone == retired_bootstrap, GetLastError());
    std::printf("broker_runtime_destination_refusals=6 verified=%d\n", verified);
    std::printf("broker_runtime_cloned_sender=%d closed_sender_refused=%d\n", admitted, revoked);
    return verified;
}

extern "C" uintptr_t await_ipc_runtime_receipt(uintptr_t previous, DWORD timeout_ms)
{
    {
        TransactionLock guard;
        if (!previous || !transaction.active || transaction.id != previous || transaction.claimed != transaction.required ||
            requested_after == previous || (runtime_receipt && runtime_receipt != previous))
            return 0;
        requested_after = previous;
    }
    const ULONGLONG deadline = GetTickCount64() + timeout_ms;
    while (GetTickCount64() < deadline)
    {
        {
            TransactionLock guard;
            if (requested_after == previous && runtime_receipt > previous &&
                transaction.active && transaction.id == runtime_receipt)
                return runtime_receipt;
        }
        Sleep(1);
    }
    return 0;
}

extern "C" bool arm_ipc_runtime_receiver()
{
    TransactionLock guard;
    if (!runtime_receipt || expected_receipt != runtime_receipt || !transaction.active ||
        transaction.id != runtime_receipt || transaction.receiver || bind_runtime_receiver)
        return false;
    bind_runtime_receiver = true;
    return true;
}

extern "C" bool bind_ipc_runtime_receiver(uintptr_t receiver)
{
    if (!bind_runtime_receiver)
        return true;
    bind_runtime_receiver = false;
    if (!bind_ipc_receipt(receiver))
        return false;
    TransactionLock guard;
    runtime_ready = transaction.id == runtime_receipt && transaction.receiver_thread == GetCurrentThreadId();
    return runtime_ready;
}

static Response exchange(const Offer &offer)
{
    Response response{offer.sequence, 0, ERROR_BROKEN_PIPE, 0};
    if (!write_value(requests, &offer, sizeof(offer)) ||
        !read_until(replies, &response, sizeof(response), GetTickCount64() + 1000) ||
        response.sequence != offer.sequence || response.reserved != 0)
        return Response{offer.sequence, 0, ERROR_BROKEN_PIPE, 0};
    return response;
}

extern "C" uintptr_t export_ipc_handle(uintptr_t source, DWORD options);
static bool close_ipc_controls();

extern "C" bool check_ipc_export_refusals()
{
    HANDLE event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
    HANDLE readonly = CreateFileMappingW(INVALID_HANDLE_VALUE, nullptr, PAGE_READONLY, 0, 4096, nullptr);
    if (!event || !readonly)
    {
        if (event)
            CloseHandle(event);
        if (readonly)
            CloseHandle(readonly);
        return false;
    }
    const auto rejected = [&](const Offer &offer, DWORD expected) {
        const auto result = exchange(offer);
        const bool valid = !result.target && result.error == expected;
        if (!valid)
            std::printf("broker_rejection sequence=%llu operation=%lu expected=%lu observed=%lu target=%d\n",
                        static_cast<unsigned long long>(offer.sequence), offer.operation, expected,
                        result.error, result.target != 0);
        return valid;
    };
    const HANDLE bootstrap = inherited ? inherited : retired_bootstrap;
    bool valid = rejected(Offer{0, 0, 3, 0}, ERROR_INVALID_PARAMETER) &&
                 rejected(Offer{next_sequence++, 0, 3, 0}, ERROR_INVALID_HANDLE) &&
                 rejected(Offer{next_sequence++, reinterpret_cast<uintptr_t>(event), 3, 0}, ERROR_INVALID_HANDLE) &&
                  rejected(Offer{next_sequence++, reinterpret_cast<uintptr_t>(bootstrap), 3, 0}, ERROR_ACCESS_DENIED) &&
                  rejected(Offer{next_sequence++, reinterpret_cast<uintptr_t>(event), 4, 0}, ERROR_INVALID_PARAMETER) &&
                  rejected(Offer{next_sequence++, 0, 3, 1}, ERROR_INVALID_PARAMETER) &&
                  rejected(Offer{next_sequence++, reinterpret_cast<uintptr_t>(event), 2, 0}, ERROR_INVALID_HANDLE) &&
                   rejected(Offer{next_sequence++, reinterpret_cast<uintptr_t>(bootstrap), 2, 0}, ERROR_INVALID_HANDLE) &&
                  rejected(Offer{next_sequence++, reinterpret_cast<uintptr_t>(readonly), 2, 0}, ERROR_INVALID_PARAMETER) &&
                  rejected(Offer{next_sequence++, reinterpret_cast<uintptr_t>(replies), 3, 0}, ERROR_ACCESS_DENIED);
    valid = !export_ipc_handle(reinterpret_cast<uintptr_t>(event), 3) && GetLastError() == ERROR_INVALID_HANDLE && valid;
    CloseHandle(readonly);
    std::printf("broker_export_refusals=%d count=11\n", valid);
    return valid;
}

extern "C" uintptr_t export_ipc_handle(uintptr_t source, DWORD options)
{
    const Offer offer{next_sequence++, source, options, 0};
    const auto result = exchange(offer);
    if (result.error != ERROR_SUCCESS || !result.target)
    {
        if (options & DUPLICATE_CLOSE_SOURCE)
        {
            const bool closed = CloseHandle(reinterpret_cast<HANDLE>(source)) != 0;
            std::printf("broker_failed_move_closed=%d\n", closed);
            if (!closed)
            {
                SetLastError(ERROR_GEN_FAILURE);
                return 0;
            }
        }
        SetLastError(result.error);
        return 0;
    }
    const unsigned probe = options == 2 ? 1u : 2u;
    if (duplicate_probe & probe)
    {
        duplicate_probe &= ~probe;
        HANDLE alias = nullptr;
        if (!DuplicateHandle(GetCurrentProcess(), reinterpret_cast<HANDLE>(source), GetCurrentProcess(),
                             &alias, 0, FALSE, DUPLICATE_SAME_ACCESS))
            return 0;
        const auto duplicate = exchange(Offer{next_sequence++, reinterpret_cast<uintptr_t>(alias), options, 0});
        CloseHandle(alias);
        const bool refused = duplicate.error == ERROR_INVALID_HANDLE && !duplicate.target;
        std::printf("broker_duplicate_with_capacity_refused=%d operation=%lu observed=%lu\n", refused, options, duplicate.error);
        if (!refused)
        {
            SetLastError(ERROR_ALREADY_EXISTS);
            return 0;
        }
    }
    if ((options & DUPLICATE_CLOSE_SOURCE) && !CloseHandle(reinterpret_cast<HANDLE>(source)))
        return 0;
    if (!(options & DUPLICATE_CLOSE_SOURCE))
    {
        DWORD flags = 0;
        if (!GetHandleInformation(reinterpret_cast<HANDLE>(source), &flags))
            return 0;
        std::printf("broker_copy_source_retained=true\n");
    }
    exported = offer;
    char fault[16]{};
    const DWORD fault_length = GetEnvironmentVariableA("VOLTEIA_FETCH_FAULT", fault, sizeof(fault));
    if (options == 3 && runtime_alias && fault_length && fault_length < sizeof(fault) &&
        (std::strcmp(fault, "partial") == 0 || std::strcmp(fault, "partial-timeout") == 0))
        partial_write = true;
    if (options == 3 && runtime_alias && fault_length && fault_length < sizeof(fault) &&
        (std::strcmp(fault, "disconnect") == 0 || std::strcmp(fault, "timeout") == 0))
    {
        DWORD flags = 0;
        assert(GetHandleInformation(requests, &flags) && GetHandleInformation(replies, &flags));
        std::printf("broker_callback_fault=%s operation=3 accepted=true controls_open=true\n", fault);
        std::fflush(stdout);
        if (std::strcmp(fault, "timeout") == 0)
            Sleep(6000);
        assert(close_ipc_controls());
        SetLastError(ERROR_BROKEN_PIPE);
        return 0;
    }
    return result.target + (invalid_ticket ? 8 : 0);
}

extern "C" bool start_ipc_partial_write(uintptr_t pipe)
{
    if (!partial_write || reinterpret_cast<HANDLE>(pipe) != runtime_destination)
        return false;
    partial_write = false;
    DWORD flags = 0;
    assert(runtime_alias && CompareObjectHandles(runtime_alias, reinterpret_cast<HANDLE>(pipe)) &&
           GetHandleInformation(requests, &flags) && GetHandleInformation(replies, &flags));
    std::printf("broker_callback_fault=%s operation=3 accepted=true controls_open=true\n",
                fetch_fault("partial-timeout") ? "partial-timeout" : "partial");
    std::fflush(stdout);
    return true;
}

extern "C" bool check_callback_export_refusals()
{
    wchar_t name[128]{};
    swprintf_s(name, L"\\\\.\\pipe\\LOCAL\\volteia-callback-refusal-%lu", GetCurrentProcessId());
    HANDLE server = CreateNamedPipeW(name, PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                                     PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT, 1, 4096, 4096, 0, nullptr);
    if (server == INVALID_HANDLE_VALUE)
        return false;
    HANDLE client = CreateFileW(name, GENERIC_READ | GENERIC_WRITE, 0, nullptr, OPEN_EXISTING, 0, nullptr);
    bool valid = client != INVALID_HANDLE_VALUE &&
                 (ConnectNamedPipe(server, nullptr) || GetLastError() == ERROR_PIPE_CONNECTED);
    if (valid)
    {
        const auto response = exchange(Offer{next_sequence++, reinterpret_cast<uintptr_t>(server), 3, 0});
        valid = response.error == ERROR_ACCESS_DENIED && !response.target;
    }
    if (client != INVALID_HANDLE_VALUE)
        valid = CloseHandle(client) && valid;
    valid = CloseHandle(server) && valid;
    std::printf("broker_callback_server_end_refused=%d\n", valid);
    HANDLE mapping = CreateFileMappingW(INVALID_HANDLE_VALUE, nullptr, PAGE_READWRITE, 0, 4096, nullptr);
    bool mapping_refused = false;
    if (mapping)
    {
        const auto response = exchange(Offer{next_sequence++, reinterpret_cast<uintptr_t>(mapping), 2, 0});
        mapping_refused = response.error == ERROR_ACCESS_DENIED && !response.target;
        mapping_refused = CloseHandle(mapping) && mapping_refused;
    }
    std::printf("broker_callback_mapping_refused=%d\n", mapping_refused);
    return valid && mapping_refused;
}

extern "C" bool check_ipc_runtime_refusals()
{
    const auto replay = exchange(previous_offer);
    const bool valid = replay.error == ERROR_INVALID_PARAMETER && !replay.target;
    std::printf("broker_cross_phase_replay_refused=%d\n", valid);
    return valid && check_ipc_export_refusals() && check_callback_export_refusals();
}

extern "C" bool abort_ipc_export(unsigned fault)
{
    HANDLE section = CreateFileMappingW(INVALID_HANDLE_VALUE, nullptr, PAGE_READWRITE, 0, 4096, nullptr);
    if (!section)
        return false;
    const uintptr_t ticket = export_ipc_handle(reinterpret_cast<uintptr_t>(section), 2);
    const bool closed = CloseHandle(section) != 0;
    if (!ticket || !closed)
        return false;
    std::printf("broker_child_abort fault=%u pending_ticket=%llu\n", fault, static_cast<unsigned long long>(ticket));
    std::fflush(stdout);
    if (fault == 3)
    {
        Sleep(6000);
        return false;
    }
    bool valid = fault == 1;
    if (fault == 2)
    {
        const auto response = exchange(Offer{next_sequence++, 0, 99, 0});
        valid = !response.target && response.error == ERROR_INVALID_PARAMETER && write_value(requests, &completed, 1);
    }
    valid = CloseHandle(requests) && valid;
    valid = CloseHandle(replies) && valid;
    requests = replies = nullptr;
    return valid;
}

static bool finish_ipc_round(bool sandboxed)
{
    const auto replay = exchange(exported);
    const auto duplicate = exchange(Offer{next_sequence++, exported.source, exported.operation, 0});
    const auto result = exchange(Offer{next_sequence++, 0, 0, 0});
    HANDLE parent = OpenProcess(PROCESS_DUP_HANDLE, FALSE, parent_pid);
    const DWORD access = parent ? ERROR_SUCCESS : GetLastError();
    if (parent)
        CloseHandle(parent);
    std::printf("broker_parent_access_after=%lu\n", access);
    return replay.error == ERROR_INVALID_PARAMETER && !replay.target &&
                       duplicate.error == ERROR_INVALID_HANDLE && !duplicate.target &&
                       result.error == ERROR_SUCCESS && !result.target &&
                       access == (sandboxed ? ERROR_ACCESS_DENIED : ERROR_SUCCESS) &&
                       write_value(requests, &completed, sizeof(completed));
}

static bool close_ipc_controls()
{
    bool valid = true;
    if (runtime_alias)
        valid = CloseHandle(runtime_alias) != 0;
    runtime_alias = runtime_destination = nullptr;
    if (requests)
        valid = CloseHandle(requests) && valid;
    if (replies)
        valid = CloseHandle(replies) && valid;
    requests = replies = nullptr;
    return valid;
}

extern "C" bool advance_ipc_export(bool sandboxed)
{
    const bool finished = finish_ipc_round(sandboxed);
    previous_offer = exported;
    if (inherited)
    {
        retired_bootstrap = inherited;
        inherited = nullptr;
    }
    DWORD ready = 0;
    if (finished && read_until(replies, &ready, sizeof(ready), GetTickCount64() + 4000) && ready == completed)
        return true;
    close_ipc_controls();
    return false;
}

extern "C" bool finish_ipc_export(bool sandboxed)
{
    const bool finished = finish_ipc_round(sandboxed);
    const bool closed = close_ipc_controls();
    return finished && closed;
}

static DWORD adopt_mapping(HANDLE candidate, HANDLE &adopted)
{
    if (!DuplicateHandle(GetCurrentProcess(), candidate, GetCurrentProcess(), &adopted,
                         FILE_MAP_READ | FILE_MAP_WRITE, FALSE, 0))
        return GetLastError();
    void *view = MapViewOfFile(adopted, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, mapping_bytes);
    if (!view)
    {
        const DWORD error = GetLastError();
        std::printf("broker_mapping_view_refused=%lu\n", error);
        return error;
    }
    MEMORY_BASIC_INFORMATION information{};
    const bool valid = VirtualQuery(view, &information, sizeof(information)) == sizeof(information) &&
                       information.Type == MEM_MAPPED && information.State == MEM_COMMIT &&
                       information.Protect == PAGE_READWRITE && information.RegionSize >= mapping_bytes;
    UnmapViewOfFile(view);
    return valid ? ERROR_SUCCESS : ERROR_INVALID_HANDLE;
}

static bool verify_partial_cancel(HANDLE child, HANDLE input, HANDLE output, ULONGLONG deadline, uintptr_t id)
{
    while (GetTickCount64() < deadline)
    {
        DWORD available = 0, flags = 0;
        if (WaitForSingleObject(child, 0) != WAIT_TIMEOUT ||
            !PeekNamedPipe(input, nullptr, 0, nullptr, &available, nullptr) ||
            !GetHandleInformation(output, &flags))
            return false;
        {
            TransactionLock guard;
            if (!transaction.active || transaction.id != id || transaction.accepted != 1 || transaction.claimed)
                return false;
            if (transaction.partial_read && !transaction.partial_cancelled)
            {
                if (!cancel_partial_read())
                    return false;
            }
            if (transaction.partial_cancelled && transaction.partial_completed && transaction.partial_returned)
            {
                transaction.partial_verified = true;
                std::printf("broker_partial_verified receipt=%llu child_running=true controls_open=true\n",
                            static_cast<unsigned long long>(id));
                return true;
            }
        }
        Sleep(1);
    }
    return false;
}

static bool verify_ipc_round(HANDLE child, HANDLE input, HANDLE output, ULONGLONG deadline,
                             unsigned required, bool callback_only, uintptr_t &sequence, unsigned extra_refusals = 0)
{
    // shortcut: one receipt thread and at most four exports, qualify actual content graphs before production use.
    uintptr_t id = 0;
    {
        TransactionLock guard;
        if (!transaction.active || transaction.required != required)
            return false;
        id = transaction.id;
    }
    unsigned accepted = 0, rejected = 0;
    const unsigned refusals = (required == 4 || callback_only ? 15u : 13u) + extra_refusals;
    for (unsigned count = 0; count < required + refusals + 1; ++count)
    {
        Offer offer{};
        if (!read_until(input, &offer, sizeof(offer), deadline))
        {
            if (callback_only)
            {
                DWORD available = 0;
                const bool connected = PeekNamedPipe(input, nullptr, 0, nullptr, &available, nullptr) != 0;
                std::printf("broker_runtime_receive_failed deadline_expired=%d child_running=%d controls_open=%d\n",
                            GetTickCount64() >= deadline, WaitForSingleObject(child, 0) == WAIT_TIMEOUT, connected);
                DWORD status = STILL_ACTIVE;
                if (GetExitCodeProcess(child, &status) && status != STILL_ACTIVE)
                    std::printf("broker_runtime_child_exit=0x%08lX\n", status);
            }
            return false;
        }
        Response response{offer.sequence, 0, ERROR_SUCCESS, 0};
        if (offer.sequence != sequence)
            response.error = ERROR_INVALID_PARAMETER;
        else
        {
            ++sequence;
            if (offer.reserved || (offer.operation != 0 && offer.operation != 2 && offer.operation != 3))
                response.error = ERROR_INVALID_PARAMETER;
            else if (!offer.operation)
            {
                if (offer.source || accepted != required || rejected != refusals)
                    return false;
                for (;;)
                {
                    {
                        TransactionLock guard;
                        if (!transaction.active || transaction.id != id)
                            return false;
                        if (transaction.claimed == required)
                            break;
                    }
                    if (GetTickCount64() >= deadline)
                        return false;
                    Sleep(1);
                }
                std::printf("broker_exports_verified=%u rejected=%u child=%lu\n", accepted, rejected, GetProcessId(child));
                return write_value(output, &response, sizeof(response));
            }
            else if (accepted >= required || !offer.source || reinterpret_cast<HANDLE>(offer.source) == INVALID_HANDLE_VALUE)
                response.error = ERROR_INVALID_HANDLE;
            else
            {
                HANDLE candidate = nullptr, adopted = nullptr;
                DWORD flags = 0, owner = 0, client = 0;
                if (!DuplicateHandle(child, reinterpret_cast<HANDLE>(offer.source), GetCurrentProcess(),
                                     &candidate, 0, FALSE, DUPLICATE_SAME_ACCESS))
                    response.error = ERROR_INVALID_HANDLE;
                else
                {
                    if (offer.operation == 2)
                    {
                        response.error = adopt_mapping(candidate, adopted);
                        if (callback_only && response.error == ERROR_SUCCESS)
                        {
                            CloseHandle(adopted);
                            adopted = nullptr;
                            response.error = ERROR_ACCESS_DENIED;
                        }
                    }
                    else if (GetFileType(candidate) != FILE_TYPE_PIPE ||
                        !GetNamedPipeInfo(candidate, &flags, nullptr, nullptr, nullptr))
                        response.error = ERROR_INVALID_HANDLE;
                    else if (!GetNamedPipeServerProcessId(candidate, &owner) || owner != GetProcessId(child))
                        response.error = ERROR_ACCESS_DENIED;
                    else if (!GetNamedPipeClientProcessId(candidate, &client) || client != GetProcessId(child))
                        response.error = ERROR_ACCESS_DENIED;
                    else if (callback_only && (flags & PIPE_SERVER_END))
                        response.error = ERROR_ACCESS_DENIED;
                    else if (!DuplicateHandle(GetCurrentProcess(), candidate, GetCurrentProcess(), &adopted,
                                               FILE_GENERIC_READ | FILE_GENERIC_WRITE, FALSE, 0))
                        response.error = GetLastError();
                    else
                        std::printf("broker_pipe_owner=%lu client=%lu server_end=%d verified=true\n",
                                    owner, client, (flags & PIPE_SERVER_END) != 0);
                    CloseHandle(candidate);
                    if (response.error == ERROR_SUCCESS)
                    {
                        response.target = retain_ipc_export(id, adopted, offer.operation);
                        if (!response.target)
                            response.error = GetLastError();
                        else
                            ++accepted;
                    }
                    if (adopted && response.error != ERROR_SUCCESS)
                        CloseHandle(adopted);
                }
            }
        }
        rejected += response.error != ERROR_SUCCESS;
        if (!write_value(output, &response, sizeof(response)))
            return false;
        if (callback_only && accepted == required && response.error == ERROR_SUCCESS &&
            offer.operation == 3 && fetch_fault("partial"))
        {
            const bool verified = verify_partial_cancel(child, input, output, deadline, id);
            std::printf("broker_partial_before_terminate=%d\n", verified);
            return false;
        }
    }
    return false;
}

extern "C" bool verify_ipc_export(HANDLE child, HANDLE input, HANDLE output, ULONGLONG deadline, unsigned required, unsigned rounds)
{
    if (rounds > 2 && rounds != 5)
        return false;
    DWORD ready = 0;
    uintptr_t sequence = 1;
    if (!read_until(input, &ready, sizeof(ready), deadline) || ready != completed ||
        !verify_ipc_round(child, input, output, deadline, required, false, sequence))
        return false;
    if (!rounds)
        return true;
    if (required != 1)
        return false;
    uintptr_t bootstrap = 0;
    for (unsigned round = 0; round < rounds; ++round)
    {
        if (!read_until(input, &ready, sizeof(ready), deadline) || ready != completed)
            return false;
        // The child can finish before the relay starts waiting for the next receipt.
        uintptr_t previous = 0;
        for (;;)
        {
            {
                TransactionLock guard;
                if (!transaction.active || transaction.accepted != transaction.required ||
                    transaction.claimed != transaction.required)
                    return false;
                if (requested_after == transaction.id)
                {
                    previous = transaction.id;
                    break;
                }
            }
            if (GetTickCount64() >= deadline)
                return false;
            Sleep(1);
        }
        if (!round)
            bootstrap = previous;
        if (end_ipc_receipt(previous) != 0)
            return false;
        const unsigned handles = rounds == 5 && (round == 2 || round == 4) ? 3u : 1u;
        const uintptr_t next = begin_ipc_receipt(handles);
        if (!next)
            return false;
        {
            TransactionLock guard;
            runtime_ready = false;
            runtime_receipt = next;
            runtime_bootstrap = bootstrap;
        }
        for (;;)
        {
            {
                TransactionLock guard;
                if (runtime_ready)
                    break;
            }
            if (GetTickCount64() >= deadline)
                return false;
            Sleep(1);
        }
        std::printf("broker_runtime_ready bootstrap=%llu receipt=%llu receiver_bound=true round=%u\n",
                    static_cast<unsigned long long>(bootstrap), static_cast<unsigned long long>(next), round + 1);
        if (!write_value(output, &completed, sizeof(completed)) ||
            !verify_ipc_round(child, input, output, deadline, handles, true, sequence, 1))
            return false;
    }
    return true;
}
