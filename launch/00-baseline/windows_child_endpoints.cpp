#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>

#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <cwchar>
#include <string>

extern "C" int check_child(DWORD parent, const wchar_t *path, uintptr_t pipe, uintptr_t reply);
extern "C" int launch_child(const wchar_t *path, const wchar_t *endpoint, bool sandboxed);

constexpr DWORD completed = 0x4f43544f;
enum class Rejection : DWORD { None, Sequence, Duplicate, Handle, Type, Owner, Direction };
enum class Exchange { Complete, Disconnected, Timeout, Invalid };
struct Offer
{
    uintptr_t sequence;
    uintptr_t handle;
};
static Exchange last_exchange = Exchange::Invalid;

static Exchange read_until(HANDLE input, void *data, DWORD length, ULONGLONG deadline)
{
    for (;;)
    {
        DWORD available = 0, bytes = 0;
        if (!PeekNamedPipe(input, nullptr, 0, nullptr, &available, nullptr))
            return Exchange::Disconnected;
        if (GetTickCount64() >= deadline)
            return Exchange::Timeout;
        if (available >= length)
            return ReadFile(input, data, length, &bytes, nullptr) && bytes == length ? Exchange::Complete
                                                                                  : Exchange::Disconnected;
        Sleep(1);
    }
}

static bool write_value(HANDLE output, const void *data, DWORD length)
{
    DWORD bytes = 0;
    return WriteFile(output, data, length, &bytes, nullptr) && bytes == length;
}

static Rejection adopt(HANDLE child, const Offer &offer, uintptr_t accepted, HANDLE &endpoint)
{
    if (!offer.sequence || offer.sequence > 2)
        return Rejection::Sequence;
    if (offer.sequence == accepted)
        return Rejection::Duplicate;
    HANDLE candidate = nullptr;
    // The source process comes from the measured launch, never from the offer.
    if (!offer.handle || !DuplicateHandle(child, reinterpret_cast<HANDLE>(offer.handle), GetCurrentProcess(),
                                          &candidate, 0, FALSE, DUPLICATE_SAME_ACCESS))
        return Rejection::Handle;
    DWORD flags = 0, owner = 0;
    Rejection rejection = Rejection::None;
    if (GetFileType(candidate) != FILE_TYPE_PIPE || !GetNamedPipeInfo(candidate, &flags, nullptr, nullptr, nullptr))
        rejection = Rejection::Type;
    else if (flags & PIPE_SERVER_END)
        rejection = Rejection::Direction;
    else if (!GetNamedPipeServerProcessId(candidate, &owner) || owner != GetProcessId(child))
        rejection = Rejection::Owner;
    else if (!DuplicateHandle(GetCurrentProcess(), candidate, GetCurrentProcess(), &endpoint,
                               FILE_GENERIC_READ | FILE_GENERIC_WRITE, FALSE, 0))
        rejection = Rejection::Handle;
    CloseHandle(candidate);
    return rejection;
}

extern "C" bool verify_child_endpoints(HANDLE child, HANDLE input, HANDLE output, ULONGLONG deadline)
{
    DWORD response = 0;
    uintptr_t accepted = 0;
    HANDLE endpoint = nullptr;
    last_exchange = read_until(input, &response, sizeof(response), deadline);
    if (last_exchange != Exchange::Complete || response != completed)
        return false;
    const Rejection expected[] = {Rejection::Sequence, Rejection::Handle, Rejection::Type, Rejection::Owner,
                                  Rejection::Direction, Rejection::None, Rejection::Duplicate, Rejection::Handle};
    bool valid = true;
    unsigned rejected = 0;
    for (const auto rejection : expected)
    {
        Offer offer{};
        last_exchange = read_until(input, &offer, sizeof(offer),
                                   std::min(deadline, GetTickCount64() + ULONGLONG{500}));
        if (last_exchange != Exchange::Complete)
        {
            valid = false;
            break;
        }
        HANDLE received = nullptr;
        const auto result = adopt(child, offer, accepted, received);
        if (result == Rejection::None)
        {
            if (endpoint)
            {
                CloseHandle(received);
                valid = false;
                break;
            }
            accepted = offer.sequence;
            endpoint = received;
        }
        if (result != rejection || !write_value(output, &result, sizeof(result)))
        {
            std::printf("export_rejection sequence=%llu expected=%lu observed=%lu\n",
                        static_cast<unsigned long long>(offer.sequence),
                        static_cast<DWORD>(rejection), static_cast<DWORD>(result));
            valid = false;
            break;
        }
        rejected += result != Rejection::None;
    }
    DWORD flags = HANDLE_FLAG_INHERIT;
    if (valid)
    {
        const DWORD challenge = completed + 1;
        valid = endpoint && GetHandleInformation(endpoint, &flags) && !(flags & HANDLE_FLAG_INHERIT) &&
                write_value(endpoint, &challenge, sizeof(challenge)) &&
                read_until(endpoint, &response, sizeof(response), deadline) == Exchange::Complete &&
                response == challenge + 1;
    }
    if (endpoint)
        CloseHandle(endpoint);
    std::printf("child_endpoints_verified=%d rejections=%u exchange=%d\n", valid, rejected, static_cast<int>(last_exchange));
    return valid;
}

static int child(int argc, wchar_t **argv)
{
    if (argc != 7)
        return 10;
    const bool sandboxed = std::wcscmp(argv[1], L"--sandbox-child") == 0;
    const DWORD parent = std::wcstoul(argv[2], nullptr, 10);
    const uintptr_t reader = _wcstoui64(argv[4], nullptr, 10), writer = _wcstoui64(argv[5], nullptr, 10);
    if (check_child(parent, argv[3], reader, writer) != (sandboxed ? 20 : 10))
        return 11;
    if (std::wcscmp(argv[6], L"silent") == 0)
    {
        Sleep(5000);
        return 12;
    }
    if (std::wcscmp(argv[6], L"disconnect") == 0)
        return 0;
    const std::wstring name = LR"(\\.\pipe\LOCAL\Volteia.Export.)" + std::to_wstring(GetCurrentProcessId());
    HANDLE server = CreateNamedPipeW(name.c_str(), PIPE_ACCESS_DUPLEX,
                                     PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_REJECT_REMOTE_CLIENTS,
                                     1, 4096, 4096, 0, nullptr);
    if (server == INVALID_HANDLE_VALUE)
        return 13;
    HANDLE client = CreateFileW(name.c_str(), FILE_GENERIC_READ | FILE_GENERIC_WRITE, 0, nullptr,
                                OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, nullptr);
    HANDLE event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    if (client == INVALID_HANDLE_VALUE || !event)
        return 14;
    const ULONGLONG deadline = GetTickCount64() + 3000;
    const auto offer = [&](DWORD sequence, HANDLE handle, Rejection expected) {
        const Offer value{sequence, reinterpret_cast<uintptr_t>(handle)};
        Rejection reply{};
        return write_value(reinterpret_cast<HANDLE>(writer), &value, sizeof(value)) &&
               read_until(reinterpret_cast<HANDLE>(reader), &reply, sizeof(reply), deadline) == Exchange::Complete &&
               reply == expected;
    };
    bool valid = offer(0, nullptr, Rejection::Sequence) && offer(1, nullptr, Rejection::Handle) &&
                 offer(1, event, Rejection::Type) &&
                 offer(1, reinterpret_cast<HANDLE>(writer), Rejection::Owner) &&
                 offer(1, server, Rejection::Direction) && offer(1, client, Rejection::None);
    valid = CloseHandle(client) && valid;
    // A closed handle value can be reused before the next request.
    valid = valid && offer(1, client, Rejection::Duplicate) && offer(2, nullptr, Rejection::Handle);
    DWORD message = 0;
    valid = valid && read_until(server, &message, sizeof(message), deadline) == Exchange::Complete &&
            message == completed + 1;
    ++message;
    valid = valid && write_value(server, &message, sizeof(message));
    HANDLE broker = OpenProcess(PROCESS_DUP_HANDLE, FALSE, parent);
    const DWORD error = broker ? 0 : GetLastError();
    if (broker)
        CloseHandle(broker);
    valid = valid && error == (sandboxed ? ERROR_ACCESS_DENIED : ERROR_SUCCESS);
    std::printf("child_created_endpoint=%d source_closed=true parent_access_after=%lu\n", valid, error);
    valid = valid && write_value(reinterpret_cast<HANDLE>(writer), &completed, sizeof(completed));
    CloseHandle(server);
    CloseHandle(event);
    return valid ? 0 : 15;
}

int wmain(int argc, wchar_t **argv)
{
    if (argc > 1 && (std::wcscmp(argv[1], L"--child") == 0 || std::wcscmp(argv[1], L"--sandbox-child") == 0))
        return child(argc, argv);
    if (argc != 2)
        return 1;
    for (bool sandboxed : {false, true})
    {
        if (launch_child(argv[1], L"export", sandboxed) != 0 || last_exchange != Exchange::Complete)
            return 2;
        if (launch_child(argv[1], L"silent", sandboxed) != 254 || last_exchange != Exchange::Timeout)
            return 3;
        if (launch_child(argv[1], L"disconnect", sandboxed) != 254 || last_exchange != Exchange::Disconnected)
            return 4;
    }
    return 0;
}
