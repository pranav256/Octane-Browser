#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <userenv.h>

#include <cstdint>
#include <cstdio>
#include <cwchar>
#include <string>
#include <vector>

extern "C" int check_child(DWORD parent, const wchar_t *path, uintptr_t pipe, uintptr_t reply)
{
    DWORD message = 0, bytes = 0;
    HANDLE input = reinterpret_cast<HANDLE>(pipe);
    BOOL read = ReadFile(input, &message, sizeof(message), &bytes, nullptr);
    CloseHandle(input);
    if (!read || bytes != sizeof(message) || message != 0x4f43544e)
        return 1;
    HANDLE output = reinterpret_cast<HANDLE>(reply);
    message += 1;
    BOOL sent = WriteFile(output, &message, sizeof(message), &bytes, nullptr);
    CloseHandle(output);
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
    std::wstring name = local ? LR"(\\.\pipe\LOCAL\Octane.Probe.)" : LR"(\\.\pipe\Octane.Probe.)";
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

extern "C" bool send_frame(uintptr_t reply, const uint8_t *pixels, DWORD length)
{
    DWORD written = 0;
    return WriteFile(reinterpret_cast<HANDLE>(reply), pixels, length, &written, nullptr) && written == length;
}

constexpr DWORD frame_bytes = 160 * 96 * 4;

static bool read_frames(HANDLE reply)
{
    std::vector<uint8_t> frame(frame_bytes);
    for (int page = 0; page < 2; ++page)
    {
        DWORD received = 0;
        if (!ReadFile(reply, frame.data(), frame_bytes, &received, nullptr) || received != frame_bytes)
            return false;
        for (size_t i = 0; i < frame.size(); i += 4)
        {
            const bool red = (i / 4 % 160 < 80) == (page == 0);
            if (frame[i] != (red ? 255 : 0) || frame[i + 1] != 0 || frame[i + 2] != (red ? 0 : 255) ||
                frame[i + 3] != 255)
            {
                std::printf("frame_mismatch page=%d pixel=%zu\n", page, i / 4);
                return false;
            }
        }
    }
    std::printf("parent_frames_verified=2 bytes=%lu\n", 2 * frame_bytes);
    return true;
}

static int launch(const wchar_t *path, const wchar_t *endpoint, bool sandboxed, HANDLE rx, HANDLE tx)
{
    wchar_t executable[MAX_PATH];
    DWORD length = GetModuleFileNameW(nullptr, executable, MAX_PATH);
    if (!length || length == MAX_PATH)
        return 3;
    SECURITY_ATTRIBUTES inherit{sizeof(inherit), nullptr, TRUE};
    HANDLE input, output;
    if (!CreatePipe(&input, &output, &inherit, 0))
        return 4;
    DWORD message = 0x4f43544e, bytes_written = 0;
    BOOL sent = WriteFile(output, &message, sizeof(message), &bytes_written, nullptr);
    CloseHandle(output);
    if (!sent || bytes_written != sizeof(message))
    {
        CloseHandle(input);
        return 4;
    }
    HANDLE reply, writer;
    // The parent waits for exit before reading. Reserve the entire fixed response up front.
    const bool paint = std::wcscmp(endpoint, L"paint") == 0;
    const DWORD expected = sizeof(DWORD) + (paint ? 2 * frame_bytes : 0);
    if (!CreatePipe(&reply, &writer, &inherit, paint ? expected : 0))
    {
        CloseHandle(input);
        return 4;
    }
    HANDLE allowed[] = {input, writer, rx, tx};
    const size_t allowed_bytes = rx ? sizeof(allowed) : 2 * sizeof(HANDLE);
    const std::wstring command = L"\"" + std::wstring(executable) +
                                 (sandboxed ? L"\" --sandbox-child " : L"\" --child ") +
                                 std::to_wstring(GetCurrentProcessId()) + L" \"" + path + L"\" " +
                                 std::to_wstring(reinterpret_cast<uintptr_t>(input)) + L" " +
                                 std::to_wstring(reinterpret_cast<uintptr_t>(writer)) + L" " + endpoint;
    auto run = [&](STARTUPINFOW &info) {
        PROCESS_INFORMATION child{};
        std::wstring arguments = command;
        if (!CreateProcessW(executable, arguments.data(), nullptr, nullptr, TRUE,
                            EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED, nullptr, nullptr, &info, &child))
        {
            std::printf("create_error=%lu\n", GetLastError());
            return DWORD{255};
        }
        HANDLE token = nullptr;
        DWORD is_container = 0, size = 0, code = 255;
        BOOL measured = OpenProcessToken(child.hProcess, TOKEN_QUERY, &token) &&
                        GetTokenInformation(token, TokenIsAppContainer, &is_container, sizeof(is_container), &size);
        if (token)
            CloseHandle(token);
        const bool resumed = measured && (is_container != 0) == sandboxed && ResumeThread(child.hThread) != DWORD(-1);
        const DWORD wait = resumed ? WaitForSingleObject(child.hProcess, 5000) : WAIT_FAILED;
        if (wait == WAIT_OBJECT_0)
        {
            if (!GetExitCodeProcess(child.hProcess, &code))
                code = 255;
        }
        else
        {
            std::printf("child_resumed=%d wait_result=%lu\n", resumed, wait);
            TerminateProcess(child.hProcess, 255);
            WaitForSingleObject(child.hProcess, 5000);
        }
        DWORD available = 0, received = 0, response = 0;
        if (!PeekNamedPipe(reply, nullptr, 0, nullptr, &available, nullptr) || available != expected ||
            (paint && !read_frames(reply)) ||
            !ReadFile(reply, &response, sizeof(response), &received, nullptr) || received != sizeof(response) ||
            response != message + 1)
        {
            std::printf("completion_reply_invalid process_exit=%lu available=%lu received=%lu\n", code, available, received);
            code = 254;
        }
        std::printf("container_expected=%d container_observed=%lu token_measured=%d child_exit=%lu\n", sandboxed,
                    is_container, measured, code);
        CloseHandle(child.hThread);
        CloseHandle(child.hProcess);
        return code;
    };

    const std::wstring name =
        L"Octane.Probe." + std::to_wstring(GetCurrentProcessId()) + L"." + std::to_wstring(GetTickCount64());
    PSID sid = nullptr;
    if (sandboxed)
    {
        HRESULT created = CreateAppContainerProfile(name.c_str(), L"Octane test",
                                                    L"Temporary renderer containment fixture", nullptr, 0, &sid);
        if (FAILED(created))
        {
            std::printf("profile_error=0x%08lX\n", static_cast<unsigned long>(created));
            CloseHandle(input);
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
    CloseHandle(reply);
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

extern "C" int create_channel_pipes(HANDLE *child_rx, HANDLE *child_tx, HANDLE *parent_tx, HANDLE *parent_rx)
{
    SECURITY_ATTRIBUTES inherit{sizeof(inherit), nullptr, TRUE};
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

extern "C" int launch_channel_child(const wchar_t *path, HANDLE rx, HANDLE tx, bool sandboxed)
{
    const auto endpoints = std::to_wstring(reinterpret_cast<uintptr_t>(rx)) + L" " +
                           std::to_wstring(reinterpret_cast<uintptr_t>(tx));
    const int result = launch(path, endpoints.c_str(), sandboxed, rx, tx);
    CloseHandle(rx);
    CloseHandle(tx);
    return result;
}
