#define WIN32_LEAN_AND_MEAN
#include <windows.h>

#include <cstdint>
#include <cstdio>

constexpr DWORD completed = 0x4f43544f;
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

extern "C" void initialize_ipc_export(uintptr_t input, uintptr_t output, DWORD parent)
{
    replies = reinterpret_cast<HANDLE>(input);
    requests = reinterpret_cast<HANDLE>(output);
    parent_pid = parent;
}

extern "C" bool ipc_export_target(uintptr_t pipe, DWORD parent)
{
    return requests && parent == parent_pid && reinterpret_cast<HANDLE>(pipe) == inherited;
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

extern "C" bool check_ipc_export_refusals()
{
    HANDLE event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
    if (!event)
        return false;
    const auto rejected = [&](const Offer &offer, DWORD expected) {
        const auto result = exchange(offer);
        return !result.target && result.error == expected;
    };
    bool valid = rejected(Offer{0, 0, 3, 0}, ERROR_INVALID_PARAMETER) &&
                 rejected(Offer{next_sequence++, 0, 3, 0}, ERROR_INVALID_HANDLE) &&
                 rejected(Offer{next_sequence++, reinterpret_cast<uintptr_t>(event), 3, 0}, ERROR_INVALID_HANDLE) &&
                 rejected(Offer{next_sequence++, reinterpret_cast<uintptr_t>(inherited), 3, 0}, ERROR_ACCESS_DENIED) &&
                 rejected(Offer{next_sequence++, reinterpret_cast<uintptr_t>(event), 2, 0}, ERROR_INVALID_PARAMETER) &&
                 rejected(Offer{next_sequence++, 0, 3, 1}, ERROR_INVALID_PARAMETER);
    CloseHandle(event);
    std::printf("broker_export_refusals=%d count=6\n", valid);
    return valid;
}

extern "C" uintptr_t export_ipc_handle(uintptr_t source, DWORD options)
{
    const Offer offer{next_sequence++, source, options, 0};
    const auto result = exchange(offer);
    if (result.error != ERROR_SUCCESS || !result.target)
    {
        SetLastError(result.error);
        return 0;
    }
    if (!CloseHandle(reinterpret_cast<HANDLE>(source)))
        return 0;
    exported = offer;
    return result.target;
}

extern "C" bool finish_ipc_export(bool sandboxed)
{
    const auto replay = exchange(exported);
    const auto duplicate = exchange(Offer{next_sequence++, exported.source, 3, 0});
    const auto result = exchange(Offer{next_sequence++, 0, 0, 0});
    HANDLE parent = OpenProcess(PROCESS_DUP_HANDLE, FALSE, parent_pid);
    const DWORD access = parent ? ERROR_SUCCESS : GetLastError();
    if (parent)
        CloseHandle(parent);
    std::printf("broker_parent_access_after=%lu\n", access);
    const bool valid = replay.error == ERROR_INVALID_PARAMETER && !replay.target &&
                       duplicate.error == ERROR_INVALID_HANDLE && !duplicate.target &&
                       result.error == ERROR_SUCCESS && !result.target &&
                       access == (sandboxed ? ERROR_ACCESS_DENIED : ERROR_SUCCESS) &&
                       write_value(requests, &completed, sizeof(completed));
    CloseHandle(requests);
    CloseHandle(replies);
    requests = replies = nullptr;
    return valid;
}

extern "C" bool verify_ipc_export(HANDLE child, HANDLE input, HANDLE output, ULONGLONG deadline)
{
    // shortcut: one sender in a disposable parent, add cancellation cleanup before production use.
    DWORD ready = 0;
    if (!read_until(input, &ready, sizeof(ready), deadline) || ready != completed)
        return false;
    uintptr_t sequence = 1;
    unsigned accepted = 0, rejected = 0;
    for (unsigned count = 0; count < 10; ++count)
    {
        Offer offer{};
        if (!read_until(input, &offer, sizeof(offer), deadline))
            return false;
        Response response{offer.sequence, 0, ERROR_SUCCESS, 0};
        if (offer.sequence != sequence)
            response.error = ERROR_INVALID_PARAMETER;
        else
        {
            ++sequence;
            if (offer.reserved || (offer.operation != 0 && offer.operation != 3))
                response.error = ERROR_INVALID_PARAMETER;
            else if (!offer.operation)
            {
                if (offer.source || accepted != 1 || rejected != 8)
                    return false;
                std::printf("broker_exports_verified=1 rejected=%u child=%lu\n", rejected, GetProcessId(child));
                return write_value(output, &response, sizeof(response));
            }
            else if (accepted || !offer.source || reinterpret_cast<HANDLE>(offer.source) == INVALID_HANDLE_VALUE)
                response.error = ERROR_INVALID_HANDLE;
            else
            {
                HANDLE candidate = nullptr, adopted = nullptr;
                DWORD flags = 0, owner = 0;
                if (!DuplicateHandle(child, reinterpret_cast<HANDLE>(offer.source), GetCurrentProcess(),
                                     &candidate, 0, FALSE, DUPLICATE_SAME_ACCESS))
                    response.error = ERROR_INVALID_HANDLE;
                else
                {
                    if (GetFileType(candidate) != FILE_TYPE_PIPE ||
                        !GetNamedPipeInfo(candidate, &flags, nullptr, nullptr, nullptr) || (flags & PIPE_SERVER_END))
                        response.error = ERROR_INVALID_HANDLE;
                    else if (!GetNamedPipeServerProcessId(candidate, &owner) || owner != GetProcessId(child))
                        response.error = ERROR_ACCESS_DENIED;
                    else if (!DuplicateHandle(GetCurrentProcess(), candidate, GetCurrentProcess(), &adopted,
                                               FILE_GENERIC_READ | FILE_GENERIC_WRITE, FALSE, 0))
                        response.error = GetLastError();
                    else
                    {
                        response.target = reinterpret_cast<uintptr_t>(adopted);
                        ++accepted;
                    }
                    CloseHandle(candidate);
                }
            }
        }
        rejected += response.error != ERROR_SUCCESS;
        if (!write_value(output, &response, sizeof(response)))
        {
            if (response.target)
                CloseHandle(reinterpret_cast<HANDLE>(response.target));
            return false;
        }
    }
    return false;
}
