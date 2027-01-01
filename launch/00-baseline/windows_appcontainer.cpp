#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <userenv.h>

#include <cstdint>
#include <cstdio>
#include <cstring>
#include <cwchar>
#include <string>
#include <vector>

constexpr DWORD completion_challenge = 0x4f43544e;

#ifdef PROCESS_WAIT_PROBE
extern "C" DWORD select_process_exit(HANDLE process, DWORD timeout_ms);
#endif

extern "C" int check_child(DWORD parent, const wchar_t *path, uintptr_t pipe, uintptr_t reply)
{
    DWORD message = 0, bytes = 0;
    HANDLE input = reinterpret_cast<HANDLE>(pipe);
    BOOL read = ReadFile(input, &message, sizeof(message), &bytes, nullptr);
#if !defined(ENDPOINT_TRANSFER_PROBE) && !defined(CHILD_ENDPOINT_PROBE) && !defined(BROKERED_IPC_PROBE)
    CloseHandle(input);
#endif
    if (!read || bytes != sizeof(message) || message != completion_challenge)
        return 1;
    HANDLE output = reinterpret_cast<HANDLE>(reply);
    message += 1;
    BOOL sent = WriteFile(output, &message, sizeof(message), &bytes, nullptr);
#if !defined(CHILD_ENDPOINT_PROBE) && !defined(BROKERED_IPC_PROBE)
    CloseHandle(output);
#endif
    if (!sent || bytes != sizeof(message))
        return 1;

    HANDLE marker =
        CreateFileW(path, GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, nullptr);
    DWORD marker_error = marker == INVALID_HANDLE_VALUE ? GetLastError() : 0;
    if (marker != INVALID_HANDLE_VALUE)
        CloseHandle(marker);
    HANDLE broker = OpenProcess(PROCESS_DUP_HANDLE, FALSE, parent);
    DWORD broker_error = broker ? 0 : GetLastError();
    if (broker)
        CloseHandle(broker);
    if (!marker_error && !broker_error)
        return 10;
    if (marker_error == ERROR_ACCESS_DENIED && broker_error == ERROR_ACCESS_DENIED)
        return 20;
    std::printf("marker_access=%lu broker_access=%lu\n", marker_error, broker_error);
    return 2;
}

// Compare the namespace used by ipc-channel with the AppContainer-local one.
extern "C" DWORD test_pipe(bool local)
{
    std::wstring name = local ? LR"(\\.\pipe\LOCAL\Volteia.Probe.)" : LR"(\\.\pipe\Volteia.Probe.)";
    name += std::to_wstring(GetCurrentProcessId());
    HANDLE server =
        CreateNamedPipeW(name.c_str(), PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
                         PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_REJECT_REMOTE_CLIENTS, 1, 0, 68 * 1024, 0, nullptr);
    if (server == INVALID_HANDLE_VALUE)
        return GetLastError();
    HANDLE client = CreateFileW(name.c_str(), FILE_GENERIC_WRITE | FILE_GENERIC_READ, 0, nullptr, OPEN_EXISTING,
                                FILE_ATTRIBUTE_NORMAL, nullptr);
    DWORD error = client == INVALID_HANDLE_VALUE ? GetLastError() : 0;
    if (client != INVALID_HANDLE_VALUE)
        CloseHandle(client);
    CloseHandle(server);
    return error;
}

constexpr DWORD width = 1280, height = 720;
constexpr DWORD frame_bytes = width * height * 4;
constexpr DWORD pipe_bytes = 64 * 1024;
static_assert(frame_bytes > pipe_bytes);

// The child must be able to leave even if the host is alive but no longer reading.
extern "C" uint8_t send_frame(uintptr_t pipe, uintptr_t reply, const uint8_t *pixels, DWORD length, DWORD sequence)
{
    HANDLE output = reinterpret_cast<HANDLE>(reply);
    HANDLE input = reinterpret_cast<HANDLE>(pipe);
    DWORD mode = PIPE_NOWAIT;
    if (!SetNamedPipeHandleState(output, &mode, nullptr, nullptr))
        return 44;
    const auto start = GetTickCount64();
    const auto deadline = start + 1500;
    DWORD offset = 0;
    while (offset < length)
    {
        if (GetTickCount64() >= deadline)
        {
            std::printf("frame_write_timeout=%lu sent=%lu elapsed_ms=%llu\n", sequence, offset, GetTickCount64() - start);
            return 41;
        }
        DWORD written = 0;
        const DWORD count = length - offset < pipe_bytes ? length - offset : pipe_bytes;
        if (!WriteFile(output, pixels + offset, count, &written, nullptr))
            return 44;
        offset += written;
        if (!written)
            Sleep(1);
    }
    if (!sequence) // The partial-sender controls stop before completing a frame.
        return 0;
    while (GetTickCount64() < deadline)
    {
        DWORD available = 0;
        if (!PeekNamedPipe(input, nullptr, 0, nullptr, &available, nullptr))
            return 44;
        if (available < sizeof(DWORD))
        {
            Sleep(1);
            continue;
        }
        DWORD ack = 0, received = 0;
        if (!ReadFile(input, &ack, sizeof(ack), &received, nullptr) || received != sizeof(ack))
            return 44;
        std::printf("frame_ack_expected=%lu received=%lu\n", sequence, ack);
        return ack == sequence ? 0 : 43;
    }
    std::printf("frame_ack_timeout=%lu elapsed_ms=%llu\n", sequence, GetTickCount64() - start);
    return 42;
}

enum class FrameResult : DWORD { Complete = 0, AwaitCancellation, Timeout = 252, Disconnected = 253, Invalid = 254 };

static FrameResult read_frames(HANDLE reply, HANDLE feedback, HANDLE child, const wchar_t *endpoint,
                               ULONGLONG deadline, DWORD &total)
{
    DWORD capacity = 0;
    if (!GetNamedPipeInfo(reply, nullptr, nullptr, &capacity, nullptr) || !capacity || capacity >= frame_bytes)
        return FrameResult::Invalid;
    std::printf("frame_bytes=%lu pipe_bytes=%lu\n", frame_bytes, capacity);
    std::vector<uint8_t> frame(frame_bytes);
    DWORD reads = 0;
    for (DWORD page = 0; page < 2; ++page)
    {
        DWORD offset = 0;
        while (offset < frame_bytes)
        {
            if (GetTickCount64() >= deadline)
                return FrameResult::Timeout;
            // This is the only reader. Never block waiting for a full frame or the next write.
            DWORD available = 0;
            if (!PeekNamedPipe(reply, nullptr, 0, nullptr, &available, nullptr))
                return GetLastError() == ERROR_BROKEN_PIPE ? FrameResult::Disconnected : FrameResult::Invalid;
            if (!available)
            {
                Sleep(1);
                continue;
            }
            if (available > capacity)
                available = capacity;
            const DWORD count = available < frame_bytes - offset ? available : frame_bytes - offset;
            DWORD received = 0;
            if (!ReadFile(reply, frame.data() + offset, count, &received, nullptr) || !received)
                return FrameResult::Invalid;
            offset += received;
            total += received;
            ++reads;
        }
        for (size_t i = 0; i < frame.size(); i += 4)
        {
            const bool red = (i / 4 % width < width / 2) == (page == 0);
            if (frame[i] != (red ? 255 : 0) || frame[i + 1] != 0 || frame[i + 2] != (red ? 0 : 255) ||
                frame[i + 3] != 255)
            {
                std::printf("frame_mismatch page=%lu pixel=%zu\n", page, i / 4);
                return FrameResult::Invalid;
            }
        }
        if (GetTickCount64() >= deadline || WaitForSingleObject(child, 0) != WAIT_TIMEOUT)
            return FrameResult::Invalid;
        if (page == 0 && std::wcscmp(endpoint, L"paint-no-ack") == 0)
            return FrameResult::AwaitCancellation;
        const bool stale = page == 1 && std::wcscmp(endpoint, L"paint-stale-ack") == 0;
        // Deliver the final ACK and teardown challenge together, in wire order.
        const DWORD packet[] = {stale ? 1UL : page + 1, completion_challenge};
        const DWORD size = page == 1 && !stale ? sizeof(packet) : sizeof(DWORD);
        DWORD written = 0;
        if (!WriteFile(feedback, packet, size, &written, nullptr) || written != size)
            return FrameResult::Invalid;
        std::printf("frame_verified=%lu ack_sent=%lu child_alive=1\n", page + 1, packet[0]);
        if (stale || (page == 0 && std::wcscmp(endpoint, L"paint-no-read") == 0))
            return FrameResult::AwaitCancellation;
    }
    std::printf("frame_payload_reads=%lu\n", reads);
    return FrameResult::Complete;
}

#ifdef ENDPOINT_TRANSFER_PROBE
// The child gets only the two control handles at CreateProcess time. The parent
// uses its own process handle and its own pipe ends, never a PID or handle from a request.
struct EndpointOffer
{
    uintptr_t receive;
    uintptr_t send;
    uintptr_t section;
};

extern "C" bool read_preferences(uintptr_t handle, uint8_t *data, DWORD size);

static bool offer_endpoints(HANDLE child, HANDLE reply, HANDLE control, HANDLE rx, HANDLE tx, ULONGLONG deadline,
                            bool malformed)
{
    // Leave the completion response queued for the launcher's independent check.
    DWORD ready = 0, bytes = 0;
    for (;;)
    {
        if (GetTickCount64() >= deadline || !PeekNamedPipe(reply, &ready, sizeof(ready), &bytes, nullptr, nullptr))
            return false;
        if (bytes == sizeof(ready))
            break;
        if (WaitForSingleObject(child, 1) != WAIT_TIMEOUT)
            return false;
    }
    if (ready != completion_challenge + 1)
        return false;

    // A partial offer is never published. The launcher reaps this child on failure,
    // which releases any target handles already created in its private handle table.
    HANDLE self = GetCurrentProcess();
    HANDLE reader = nullptr, writer = nullptr, section = nullptr;
    if (!DuplicateHandle(self, rx, child, &reader, 0, FALSE, DUPLICATE_SAME_ACCESS) ||
        !DuplicateHandle(self, tx, child, &writer, 0, FALSE, DUPLICATE_SAME_ACCESS))
        return false;
    HANDLE mapping = CreateFileMappingW(INVALID_HANDLE_VALUE, nullptr, PAGE_READWRITE, 0, sizeof(ready), nullptr);
    if (!mapping)
        return false;
    void *view = MapViewOfFile(mapping, FILE_MAP_WRITE, 0, 0, sizeof(ready));
    if (view)
        std::memcpy(view, &ready, sizeof(ready));
    const bool mapped = view && UnmapViewOfFile(view) &&
                        DuplicateHandle(self, mapping, child, &section, FILE_MAP_READ, FALSE, 0);
    CloseHandle(mapping);
    if (!mapped)
        return false;
    const EndpointOffer offer{reinterpret_cast<uintptr_t>(reader), reinterpret_cast<uintptr_t>(malformed ? reader : writer),
                              reinterpret_cast<uintptr_t>(section)};
    return WriteFile(control, &offer, sizeof(offer), &bytes, nullptr) && bytes == sizeof(offer);
}

extern "C" bool receive_endpoints(uintptr_t pipe, uintptr_t *rx, uintptr_t *tx)
{
    HANDLE control = reinterpret_cast<HANDLE>(pipe);
    EndpointOffer offer{};
    DWORD bytes = 0;
    const bool received = ReadFile(control, &offer, sizeof(offer), &bytes, nullptr) && bytes == sizeof(offer);
    CloseHandle(control);
    if (!received || offer.receive == offer.send || offer.section == offer.receive || offer.section == offer.send)
        return false;
    for (uintptr_t value : {offer.receive, offer.send, offer.section})
    {
        DWORD flags = 0;
        if (!GetHandleInformation(reinterpret_cast<HANDLE>(value), &flags) || (flags & HANDLE_FLAG_INHERIT))
            return false;
    }
    DWORD ready = 0;
    if (!read_preferences(offer.section, reinterpret_cast<uint8_t *>(&ready), sizeof(ready)) ||
        ready != completion_challenge + 1)
        return false;
    *rx = offer.receive;
    *tx = offer.send;
    return true;
}
#endif

#ifdef CHILD_ENDPOINT_PROBE
extern "C" bool verify_child_endpoints(HANDLE child, HANDLE input, HANDLE output, ULONGLONG deadline);
#endif
#ifdef BROKERED_IPC_PROBE
extern "C" bool verify_ipc_export(HANDLE child, HANDLE input, HANDLE output, ULONGLONG deadline, unsigned required, unsigned rounds);
extern "C" void remember_inherited_ipc(HANDLE pipe);
#endif

static int launch(const wchar_t *path, const wchar_t *endpoint, bool sandboxed, HANDLE rx, HANDLE tx,
                  HANDLE namespace_input = nullptr, HANDLE namespace_output = nullptr)
{
    wchar_t executable[MAX_PATH];
    DWORD length = GetModuleFileNameW(nullptr, executable, MAX_PATH);
    if (!length || length == MAX_PATH)
        return 3;
    SECURITY_ATTRIBUTES inherit{sizeof(inherit), nullptr, TRUE};
    HANDLE input, output;
    if (!CreatePipe(&input, &output, &inherit, 0))
        return 4;
    const bool fault = std::wcscmp(endpoint, L"paint-stall") == 0 || std::wcscmp(endpoint, L"paint-disconnect") == 0;
    const bool paint = std::wcscmp(endpoint, L"paint") == 0 || std::wcsncmp(endpoint, L"paint-", 6) == 0;
    DWORD bytes_written = 0;
    if (!paint && (!WriteFile(output, &completion_challenge, sizeof(DWORD), &bytes_written, nullptr) ||
                   bytes_written != sizeof(DWORD)))
    {
        CloseHandle(input);
        CloseHandle(output);
        return 4;
    }
    HANDLE reply, writer;
    if (!CreatePipe(&reply, &writer, &inherit, paint ? pipe_bytes : 0))
    {
        CloseHandle(input);
        CloseHandle(output);
        return 4;
    }
#ifdef ENDPOINT_TRANSFER_PROBE
    HANDLE allowed[] = {input, writer};
    const size_t allowed_bytes = sizeof(allowed);
#else
    HANDLE allowed[6]{};
    size_t allowed_count = 0;
    for (HANDLE handle : {input, writer, rx, tx, namespace_input, namespace_output})
        if (handle)
            allowed[allowed_count++] = handle;
    const size_t allowed_bytes = allowed_count * sizeof(HANDLE);
#endif
    const std::wstring command = L"\"" + std::wstring(executable) +
                                 (sandboxed ? L"\" --sandbox-child " : L"\" --child ") +
                                 std::to_wstring(GetCurrentProcessId()) + L" \"" + path + L"\" " +
                                 std::to_wstring(reinterpret_cast<uintptr_t>(input)) + L" " +
                                  std::to_wstring(reinterpret_cast<uintptr_t>(writer)) + L" " + endpoint +
                                  (namespace_input ? L" " + std::to_wstring(reinterpret_cast<uintptr_t>(namespace_input)) +
                                                         L" " + std::to_wstring(reinterpret_cast<uintptr_t>(namespace_output))
                                                   : L"");
    auto run = [&](STARTUPINFOW &info) {
        PROCESS_INFORMATION child{};
        std::wstring arguments = command;
        if (!CreateProcessW(executable, arguments.data(), nullptr, nullptr, TRUE,
                            EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED, nullptr, nullptr, &info, &child))
        {
            std::printf("create_error=%lu\n", GetLastError());
            return DWORD{255};
        }
        // Keeping a second writer open in the parent would hide an early disconnect.
#ifdef CHILD_ENDPOINT_PROBE
        CloseHandle(writer);
        writer = nullptr;
#else
        if (paint
#ifdef BROKERED_IPC_PROBE
            || std::wcsncmp(endpoint, L"brokered-", 9) == 0
#endif
        )
        {
            CloseHandle(writer);
            writer = nullptr;
        }
#endif
        HANDLE token = nullptr;
        DWORD is_container = 0, size = 0, code = 255;
        BOOL measured = OpenProcessToken(child.hProcess, TOKEN_QUERY, &token) &&
                        GetTokenInformation(token, TokenIsAppContainer, &is_container, sizeof(is_container), &size);
        if (token)
            CloseHandle(token);
        const auto start = GetTickCount64();
        ULONGLONG timeout_ms = 5000;
#ifdef BROKERED_IPC_PROBE
        wchar_t native_http[2]{};
        if ((std::wcsncmp(endpoint, L"brokered-provider-execute ", 26) == 0 ||
             std::wcsncmp(endpoint, L"brokered-document ", 18) == 0) &&
            GetEnvironmentVariableW(L"VOLTEIA_NATIVE_HTTP", native_http, 2) == 1 && native_http[0] == L'1')
        {
            // The original document stays alive until the second document completes.
            timeout_ms = 15000;
            std::printf("broker_navigation_budget_ms=15000\n");
        }
#endif
        const auto deadline = start + timeout_ms;
        bool resumed = measured && (is_container != 0) == sandboxed && ResumeThread(child.hThread) != DWORD(-1);
#ifdef ENDPOINT_TRANSFER_PROBE
        const bool malformed = std::wcscmp(endpoint, L"brokered malformed") == 0;
        if (resumed && !offer_endpoints(child.hProcess, reply, output, rx, tx, deadline, malformed))
        {
            std::printf("endpoint_offer_failed=%lu\n", GetLastError());
            resumed = false;
        }
#endif
#ifdef CHILD_ENDPOINT_PROBE
        if (resumed && !verify_child_endpoints(child.hProcess, reply, output, deadline))
            resumed = false;
#endif
#ifdef BROKERED_IPC_PROBE
        if (resumed && std::wcsncmp(endpoint, L"brokered-", 9) == 0 &&
            !verify_ipc_export(child.hProcess, reply, output, deadline,
                               std::wcsncmp(endpoint, L"brokered-combined ", 18) == 0 ? 4u : 1u,
                               (sandboxed && std::wcsncmp(endpoint, L"brokered-provider-execute ", 26) == 0) ? 5u :
                               std::wcsncmp(endpoint, L"brokered-fetch-repeat ", 22) == 0 ? 2u :
                               (std::wcsncmp(endpoint, L"brokered-fetch ", 15) == 0 ||
                                std::wcsncmp(endpoint, L"brokered-document ", 18) == 0) ? 1u : 0u))
            resumed = false;
#endif
        DWORD total = 0;
        const auto frames = resumed && paint ? read_frames(reply, output, child.hProcess, endpoint, deadline, total)
                                             : FrameResult::Complete;
        const bool cancelling = frames == FrameResult::AwaitCancellation;
        const bool wait_for_exit = frames == FrameResult::Complete || cancelling;
        const auto now = GetTickCount64();
        const DWORD remaining = now < deadline ? static_cast<DWORD>(deadline - now) : 0;
        DWORD wait = WAIT_FAILED;
        if (resumed && wait_for_exit)
#ifdef PROCESS_WAIT_PROBE
            wait = remaining ? select_process_exit(child.hProcess, remaining) : WAIT_TIMEOUT;
#else
            wait = remaining ? WaitForSingleObject(child.hProcess, remaining) : WAIT_TIMEOUT;
#endif
        bool reaped = wait == WAIT_OBJECT_0;
        if (reaped)
        {
            if (!GetExitCodeProcess(child.hProcess, &code))
                code = 255;
        }
        else
        {
            if (wait_for_exit)
                std::printf("child_resumed=%d wait_result=%lu\n", resumed, wait);
            TerminateProcess(child.hProcess, 255);
            const DWORD cleanup = WaitForSingleObject(child.hProcess, 5000);
            reaped = cleanup == WAIT_OBJECT_0;
            if (!reaped)
                std::printf("child_reap_failed=%lu error=%lu\n", cleanup,
                            cleanup == WAIT_FAILED ? GetLastError() : 0);
            // A failure before the deliberate 128 KiB prefix is not the injected fault.
            if (!wait_for_exit && reaped && (!fault || total == 128 * 1024))
                code = static_cast<DWORD>(frames);
        }
        DWORD available = 0, received = 0, response = 0;
        if (cancelling)
        {
            // A watchdog kill, early exit, or unsolicited next frame must never pass a control.
            const bool stopped = std::wcscmp(endpoint, L"paint-no-read") == 0;
            const bool peeked = PeekNamedPipe(reply, nullptr, 0, nullptr, &available, nullptr) != 0;
            if (wait != WAIT_OBJECT_0 || (!peeked && GetLastError() != ERROR_BROKEN_PIPE) ||
                available != (stopped ? pipe_bytes : 0) || code == 0)
                code = 254;
            std::printf("cancel_exit=%lu queued=%lu consumed=%lu elapsed_ms=%llu\n", code, available, total,
                        GetTickCount64() - start);
        }
        else if (frames != FrameResult::Complete)
        {
            std::printf("frame_rejected=%lu bytes=%lu elapsed_ms=%llu\n", code, total, GetTickCount64() - start);
        }
        else if (!PeekNamedPipe(reply, nullptr, 0, nullptr, &available, nullptr) || available != sizeof(response) ||
                 !ReadFile(reply, &response, sizeof(response), &received, nullptr) || received != sizeof(response) ||
                 response != completion_challenge + 1)
        {
            std::printf("completion_reply_invalid process_exit=%lu available=%lu received=%lu\n", code, available, received);
            code = 254;
        }
        else if (paint && code == 0)
            std::printf("parent_frames_verified=2 bytes=%lu elapsed_ms=%llu\n", total, GetTickCount64() - start);
        if (!reaped)
            code = 251;
        std::printf("child_reaped=%d\n", reaped);
        std::printf("container_expected=%d container_observed=%lu token_measured=%d child_exit=%lu\n", sandboxed,
                    is_container, measured, code);
        CloseHandle(child.hThread);
        CloseHandle(child.hProcess);
        return code;
    };

    const std::wstring name =
        L"Volteia.Probe." + std::to_wstring(GetCurrentProcessId()) + L"." + std::to_wstring(GetTickCount64());
    PSID sid = nullptr;
    if (sandboxed)
    {
        HRESULT created = CreateAppContainerProfile(name.c_str(), L"Volteia test",
                                                    L"Temporary renderer containment fixture", nullptr, 0, &sid);
        if (FAILED(created))
        {
            std::printf("profile_error=0x%08lX\n", static_cast<unsigned long>(created));
            CloseHandle(input);
            CloseHandle(output);
            CloseHandle(reply);
            CloseHandle(writer);
            return 5;
        }
    }
    SIZE_T bytes = 0;
    DWORD attributes = sandboxed ? 2 : 1;
    InitializeProcThreadAttributeList(nullptr, attributes, 0, &bytes);
    std::vector<unsigned char> buffer(bytes);
    STARTUPINFOEXW sandbox{};
    sandbox.StartupInfo.cb = sizeof(sandbox);
    sandbox.lpAttributeList = reinterpret_cast<LPPROC_THREAD_ATTRIBUTE_LIST>(buffer.data());
    SECURITY_CAPABILITIES capabilities{};
    capabilities.AppContainerSid = sid;
    DWORD code = 255;
    if (bytes && InitializeProcThreadAttributeList(sandbox.lpAttributeList, attributes, 0, &bytes))
    {
        if (UpdateProcThreadAttribute(sandbox.lpAttributeList, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, allowed,
                                      allowed_bytes, nullptr, nullptr) &&
            (!sandboxed ||
             UpdateProcThreadAttribute(sandbox.lpAttributeList, 0, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
                                       &capabilities, sizeof(capabilities), nullptr, nullptr)))
        {
            code = run(sandbox.StartupInfo);
        }
        else
        {
            std::printf("capabilities_error=%lu\n", GetLastError());
        }
        DeleteProcThreadAttributeList(sandbox.lpAttributeList);
    }
    CloseHandle(input);
    CloseHandle(output);
    CloseHandle(reply);
    if (writer)
        CloseHandle(writer);
    if (sandboxed)
    {
        FreeSid(sid);
        HRESULT deleted = DeleteAppContainerProfile(name.c_str());
        std::printf("profile_cleanup=0x%08lX\n", static_cast<unsigned long>(deleted));
        if (FAILED(deleted))
            return 6;
    }
    return static_cast<int>(code);
}

extern "C" int launch_child(const wchar_t *path, const wchar_t *endpoint, bool sandboxed)
{
    return launch(path, endpoint, sandboxed, nullptr, nullptr);
}

#ifdef INHERITED_IPC_PROBE
extern "C" uintptr_t take_inherited_ipc(uintptr_t value, DWORD parent)
{
    static bool taken = false;
    HANDLE pipe = reinterpret_cast<HANDLE>(value);
    DWORD flags = 0, owner = 0;
    if (taken || !value || pipe == INVALID_HANDLE_VALUE || GetFileType(pipe) != FILE_TYPE_PIPE ||
        !GetNamedPipeInfo(pipe, &flags, nullptr, nullptr, nullptr) || (flags & PIPE_SERVER_END))
    {
        SetLastError(ERROR_INVALID_HANDLE);
        return 0;
    }
    if (parent == GetCurrentProcessId() || !GetNamedPipeServerProcessId(pipe, &owner) || owner != parent)
    {
        SetLastError(ERROR_ACCESS_DENIED);
        return 0;
    }
    HANDLE adopted = nullptr;
    if (!DuplicateHandle(GetCurrentProcess(), pipe, GetCurrentProcess(), &adopted,
                         FILE_GENERIC_READ | FILE_GENERIC_WRITE, FALSE, 0))
        return 0;
    CloseHandle(pipe);
    taken = true;
#ifdef BROKERED_IPC_PROBE
    remember_inherited_ipc(adopted);
#endif
    std::printf("inherited_endpoint_owner=%lu identity_verified=true\n", owner);
    return reinterpret_cast<uintptr_t>(adopted);
}

static int launch_inherited_ipc_with_pipes(const wchar_t *path, const wchar_t *name, const wchar_t *mode,
                                          bool sandboxed, HANDLE input, HANDLE output)
{
    SECURITY_ATTRIBUTES inherit{sizeof(inherit), nullptr, TRUE};
    const std::wstring pipe_name = L"\\\\.\\pipe\\LOCAL\\rust-ipc-" + std::wstring(name);
    HANDLE pipe;
    if (std::wcscmp(mode, L"inherited-event") == 0)
        pipe = CreateEventW(&inherit, TRUE, FALSE, nullptr);
    else if (std::wcscmp(mode, L"inherited-server") == 0)
        pipe = CreateNamedPipeW((pipe_name + L"-rejected").c_str(), PIPE_ACCESS_DUPLEX,
                                PIPE_TYPE_BYTE | PIPE_REJECT_REMOTE_CLIENTS, 1, 0, 4096, 0, &inherit);
    else
        pipe = CreateFileW(pipe_name.c_str(), FILE_GENERIC_READ | FILE_GENERIC_WRITE, 0, &inherit,
                           OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, nullptr);
    if (!pipe || pipe == INVALID_HANDLE_VALUE)
        return 7;
    const std::wstring endpoint = std::wstring(mode) + L" volteia-inherited:" +
                                  std::to_wstring(reinterpret_cast<uintptr_t>(pipe)) + L":" +
                                  std::to_wstring(GetCurrentProcessId());
    const int code = launch(path, endpoint.c_str(), sandboxed, pipe, nullptr, input, output);
    CloseHandle(pipe);
    return code;
}

extern "C" int launch_inherited_ipc(const wchar_t *path, const wchar_t *name, const wchar_t *mode, bool sandboxed)
{
    return launch_inherited_ipc_with_pipes(path, name, mode, sandboxed, nullptr, nullptr);
}

extern "C" int launch_inherited_namespace(const wchar_t *path, const wchar_t *name, const wchar_t *mode,
                                         bool sandboxed, uintptr_t input, uintptr_t output)
{
    HANDLE reader = nullptr, writer = nullptr;
    if (!input || input == output ||
        !DuplicateHandle(GetCurrentProcess(), reinterpret_cast<HANDLE>(input), GetCurrentProcess(),
                         &reader, FILE_GENERIC_READ, TRUE, 0) ||
        !DuplicateHandle(GetCurrentProcess(), reinterpret_cast<HANDLE>(output), GetCurrentProcess(),
                         &writer, FILE_GENERIC_WRITE | FILE_READ_ATTRIBUTES, TRUE, 0))
    {
        if (reader)
            CloseHandle(reader);
        return 8;
    }
    const int code = launch_inherited_ipc_with_pipes(path, name, mode, sandboxed, reader, writer);
    CloseHandle(reader);
    CloseHandle(writer);
    return code;
}

extern "C" uintptr_t take_namespace_pipe(uintptr_t value, DWORD parent, bool writing)
{
    HANDLE pipe = reinterpret_cast<HANDLE>(value), adopted = nullptr;
    DWORD owner = 0, flags = 0, mode = 0;
    if (!value || pipe == INVALID_HANDLE_VALUE || GetFileType(pipe) != FILE_TYPE_PIPE ||
        !GetHandleInformation(pipe, &flags) || !(flags & HANDLE_FLAG_INHERIT) ||
        !GetNamedPipeInfo(pipe, &mode, nullptr, nullptr, nullptr) ||
        ((mode & PIPE_SERVER_END) != 0) == writing ||
        !GetNamedPipeServerProcessId(pipe, &owner) || owner != parent || parent == GetCurrentProcessId() ||
        !DuplicateHandle(GetCurrentProcess(), pipe, GetCurrentProcess(), &adopted,
                         writing ? FILE_GENERIC_WRITE : FILE_GENERIC_READ, FALSE, 0))
        return 0;
    CloseHandle(pipe);
    std::printf("namespace_endpoint_owner=%lu writing=%d verified=true\n", owner, writing);
    return reinterpret_cast<uintptr_t>(adopted);
}

extern "C" bool check_namespace_pipe_refusals(uintptr_t input, uintptr_t output, DWORD parent)
{
    HANDLE local = nullptr;
    if (!DuplicateHandle(GetCurrentProcess(), reinterpret_cast<HANDLE>(input), GetCurrentProcess(),
                         &local, 0, FALSE, DUPLICATE_SAME_ACCESS))
        return false;
    DWORD wrong_parent = 1;
    while (wrong_parent == parent || wrong_parent == GetCurrentProcessId())
        ++wrong_parent;
    const bool valid = !take_namespace_pipe(0, parent, false) &&
                       !take_namespace_pipe(input, wrong_parent, false) &&
                       !take_namespace_pipe(input, parent, true) &&
                       !take_namespace_pipe(output, parent, false) &&
                       !take_namespace_pipe(reinterpret_cast<uintptr_t>(local), parent, false);
    CloseHandle(local);
    std::printf("namespace_admission_refusals=5 verified=%d\n", valid);
    return valid;
}
#endif

extern "C" int launch_preferences(const wchar_t *path, const uint8_t *data, DWORD size, bool sandboxed)
{
    HANDLE section = CreateFileMappingW(INVALID_HANDLE_VALUE, nullptr, PAGE_READWRITE, 0, size, nullptr);
    if (!section)
        return 70;
    void *view = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, size);
    if (!view)
    {
        CloseHandle(section);
        return 71;
    }
    std::memcpy(view, data, size);
    // Reduce access inside the parent, then discard its writable handle before launch.
    HANDLE reader = nullptr;
    HANDLE self = GetCurrentProcess();
    const bool ready = UnmapViewOfFile(view) &&
                       DuplicateHandle(self, section, self, &reader, FILE_MAP_READ, TRUE, 0);
    CloseHandle(section);
    if (!ready)
        return 72;
    const auto args = std::to_wstring(reinterpret_cast<uintptr_t>(reader)) + L" " + std::to_wstring(size);
    const int result = launch(path, args.c_str(), sandboxed, reader, nullptr);
    CloseHandle(reader);
    return result;
}

extern "C" bool read_preferences(uintptr_t handle, uint8_t *data, DWORD size)
{
    HANDLE reader = reinterpret_cast<HANDLE>(handle);
    void *writable = MapViewOfFile(reader, FILE_MAP_WRITE, 0, 0, size);
    const bool denied = !writable && GetLastError() == ERROR_ACCESS_DENIED;
    if (writable)
        UnmapViewOfFile(writable);
    const void *view = MapViewOfFile(reader, FILE_MAP_READ, 0, 0, size);
    CloseHandle(reader);
    if (!view)
        return false;
    std::memcpy(data, view, size);
    return UnmapViewOfFile(view) && denied;
}

extern "C" int create_channel_pipes(HANDLE *child_rx, HANDLE *child_tx, HANDLE *parent_tx, HANDLE *parent_rx)
{
    SECURITY_ATTRIBUTES inherit{sizeof(inherit), nullptr, TRUE};
#ifdef ENDPOINT_TRANSFER_PROBE
    inherit.bInheritHandle = FALSE;
#endif
    if (!CreatePipe(child_rx, parent_tx, &inherit, 0))
        return 1;
    if (!CreatePipe(parent_rx, child_tx, &inherit, 0))
    {
        CloseHandle(*child_rx);
        CloseHandle(*parent_tx);
        return 2;
    }
    if (!SetHandleInformation(*parent_tx, HANDLE_FLAG_INHERIT, 0) ||
        !SetHandleInformation(*parent_rx, HANDLE_FLAG_INHERIT, 0))
    {
        CloseHandle(*child_rx);
        CloseHandle(*child_tx);
        CloseHandle(*parent_tx);
        CloseHandle(*parent_rx);
        return 3;
    }
    return 0;
}

#ifdef ENDPOINT_TRANSFER_PROBE
extern "C" int reject_duplicate_endpoint(const wchar_t *path, bool sandboxed)
{
    HANDLE rx, tx, parent_tx, parent_rx;
    if (create_channel_pipes(&rx, &tx, &parent_tx, &parent_rx) != 0)
        return 255;
    const int result = launch(path, L"brokered malformed", sandboxed, rx, tx);
    CloseHandle(rx);
    CloseHandle(tx);
    CloseHandle(parent_tx);
    CloseHandle(parent_rx);
    return result;
}
#endif

extern "C" int launch_channel_child(const wchar_t *path, HANDLE rx, HANDLE tx, bool sandboxed)
{
#ifdef ENDPOINT_TRANSFER_PROBE
    const std::wstring endpoints = L"brokered brokered";
#else
    const auto endpoints = std::to_wstring(reinterpret_cast<uintptr_t>(rx)) + L" " +
                           std::to_wstring(reinterpret_cast<uintptr_t>(tx));
#endif
    const int result = launch(path, endpoints.c_str(), sandboxed, rx, tx);
    CloseHandle(rx);
    CloseHandle(tx);
    return result;
}
