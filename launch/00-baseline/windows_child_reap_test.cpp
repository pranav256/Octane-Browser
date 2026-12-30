#define WIN32_LEAN_AND_MEAN
#include <windows.h>

#include <cassert>
#include <cstdio>
#include <cwchar>

static DWORD cleanup_result = WAIT_OBJECT_0;
static unsigned waits = 0;

static DWORD probe_wait(HANDLE process, DWORD timeout)
{
    const DWORD observed = WaitForSingleObject(process, timeout);
    if (++waits == 1)
    {
        assert(observed == WAIT_TIMEOUT);
        return observed;
    }
    assert(waits == 2 && timeout == 5000 && observed == WAIT_OBJECT_0);
    if (cleanup_result == WAIT_FAILED)
        SetLastError(ERROR_INVALID_HANDLE);
    return cleanup_result;
}

// Report a failed cleanup wait only after the real child is safely terminated.
#define WaitForSingleObject probe_wait
#include "windows_appcontainer.cpp"
#undef WaitForSingleObject

int wmain(int argc, wchar_t **argv)
{
    if (argc > 1 && std::wcscmp(argv[1], L"--child") == 0)
    {
        Sleep(INFINITE);
        return 1;
    }
    for (DWORD result : {DWORD{WAIT_OBJECT_0}, DWORD{WAIT_TIMEOUT}, DWORD{WAIT_FAILED}})
    {
        cleanup_result = result;
        waits = 0;
        const int code = launch_child(L"", L"reap-test", false);
        const bool verified = waits == 2 && code == (result == WAIT_OBJECT_0 ? 254 : 251);
        std::printf("child_reap_test cleanup_wait=%lu result=%d verified=%d\n", result, code, verified);
        if (!verified)
            return 1;
    }
}
