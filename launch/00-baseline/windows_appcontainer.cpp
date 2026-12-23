#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <userenv.h>

#include <cstdint>
#include <cstdio>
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

extern "C" int launch_child(const wchar_t *path, const wchar_t *endpoint, bool sandboxed)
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
    if (!CreatePipe(&reply, &writer, &inherit, 0))
    {
        CloseHandle(input);
        return 4;
    }
    HANDLE allowed[] = {input, writer};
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
        if (measured && (is_container != 0) == sandboxed && ResumeThread(child.hThread) != DWORD(-1) &&
            WaitForSingleObject(child.hProcess, 5000) == WAIT_OBJECT_0)
        {
            if (!GetExitCodeProcess(child.hProcess, &code))
                code = 255;
        }
        else
        {
            TerminateProcess(child.hProcess, 255);
            WaitForSingleObject(child.hProcess, 5000);
        }
        DWORD available = 0, received = 0, response = 0;
        if (!PeekNamedPipe(reply, nullptr, 0, nullptr, &available, nullptr) || available != sizeof(response) ||
            !ReadFile(reply, &response, sizeof(response), &received, nullptr) || received != sizeof(response) ||
            response != message + 1)
            code = 254;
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
                                      sizeof(allowed), nullptr, nullptr) &&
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
