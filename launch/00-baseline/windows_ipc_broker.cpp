#define WIN32_LEAN_AND_MEAN
#include <windows.h>

#include <cstdint>
#include <cstdio>

constexpr DWORD completed = 0x4f43544f;
constexpr SIZE_T mapping_bytes = sizeof("parent mapping") - 1;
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
    bool valid = rejected(Offer{0, 0, 3, 0}, ERROR_INVALID_PARAMETER) &&
                 rejected(Offer{next_sequence++, 0, 3, 0}, ERROR_INVALID_HANDLE) &&
                 rejected(Offer{next_sequence++, reinterpret_cast<uintptr_t>(event), 3, 0}, ERROR_INVALID_HANDLE) &&
                 rejected(Offer{next_sequence++, reinterpret_cast<uintptr_t>(inherited), 3, 0}, ERROR_ACCESS_DENIED) &&
                  rejected(Offer{next_sequence++, reinterpret_cast<uintptr_t>(event), 4, 0}, ERROR_INVALID_PARAMETER) &&
                  rejected(Offer{next_sequence++, 0, 3, 1}, ERROR_INVALID_PARAMETER) &&
                  rejected(Offer{next_sequence++, reinterpret_cast<uintptr_t>(event), 2, 0}, ERROR_INVALID_HANDLE) &&
                  rejected(Offer{next_sequence++, reinterpret_cast<uintptr_t>(inherited), 2, 0}, ERROR_INVALID_HANDLE) &&
                  rejected(Offer{next_sequence++, reinterpret_cast<uintptr_t>(readonly), 2, 0}, ERROR_INVALID_PARAMETER) &&
                  rejected(Offer{next_sequence++, reinterpret_cast<uintptr_t>(replies), 3, 0}, ERROR_ACCESS_DENIED);
    CloseHandle(event);
    CloseHandle(readonly);
    std::printf("broker_export_refusals=%d count=10\n", valid);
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
    return result.target;
}

extern "C" bool finish_ipc_export(bool sandboxed)
{
    const auto replay = exchange(exported);
    const auto duplicate = exchange(Offer{next_sequence++, exported.source, exported.operation, 0});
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

extern "C" bool verify_ipc_export(HANDLE child, HANDLE input, HANDLE output, ULONGLONG deadline, unsigned required)
{
    // shortcut: one or four handles and a 14-byte mapping view, add framing and cancellation cleanup before production use.
    if (required != 1 && required != 4)
        return false;
    DWORD ready = 0;
    if (!read_until(input, &ready, sizeof(ready), deadline) || ready != completed)
        return false;
    uintptr_t sequence = 1;
    unsigned accepted = 0, rejected = 0;
    for (unsigned count = 0; count < required + 13; ++count)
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
            if (offer.reserved || (offer.operation != 0 && offer.operation != 2 && offer.operation != 3))
                response.error = ERROR_INVALID_PARAMETER;
            else if (!offer.operation)
            {
                if (offer.source || accepted != required || rejected != 12)
                    return false;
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
                        response.error = adopt_mapping(candidate, adopted);
                    else if (GetFileType(candidate) != FILE_TYPE_PIPE ||
                        !GetNamedPipeInfo(candidate, &flags, nullptr, nullptr, nullptr))
                        response.error = ERROR_INVALID_HANDLE;
                    else if (!GetNamedPipeServerProcessId(candidate, &owner) || owner != GetProcessId(child))
                        response.error = ERROR_ACCESS_DENIED;
                    else if (!GetNamedPipeClientProcessId(candidate, &client) || client != GetProcessId(child))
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
                        DWORD flags = HANDLE_FLAG_INHERIT;
                        if (!GetHandleInformation(adopted, &flags) || (flags & HANDLE_FLAG_INHERIT))
                            response.error = ERROR_INVALID_HANDLE;
                        else
                        {
                            response.target = reinterpret_cast<uintptr_t>(adopted);
                            ++accepted;
                        }
                    }
                    if (adopted && response.error != ERROR_SUCCESS)
                        CloseHandle(adopted);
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
