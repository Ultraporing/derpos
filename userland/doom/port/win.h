// The few Windows functions the port uses, declared here so that no SDK headers are needed.
#pragma once
#include <stddef.h>
#include <stdint.h>
typedef void *HANDLE;
typedef uint32_t DWORD, UINT;
typedef uint64_t WPARAM;
typedef int64_t LPARAM, LRESULT;
typedef uint16_t WCHAR;
typedef LRESULT (*WNDPROC)(HANDLE, UINT, WPARAM, LPARAM);
typedef struct {
    UINT style;
    WNDPROC proc;
    int class_extra, window_extra;
    HANDLE instance, icon, cursor, background;
    const WCHAR *menu, *name;
} WNDCLASSW;
typedef struct {
    HANDLE window;
    UINT message;
    WPARAM wparam;
    LPARAM lparam;
    DWORD time;
    int x, y;
    DWORD extra;
} MSG;
typedef struct {
    DWORD size;
    int width, height;
    uint16_t planes, bits;
    DWORD compression, image_size;
    int x_per_meter, y_per_meter;
    DWORD used, important;
} BITMAPINFOHEADER;

HANDLE GetStdHandle(DWORD which);
int WriteFile(HANDLE f, const void *p, DWORD n, DWORD *done, void *overlapped);
int ReadFile(HANDLE f, void *p, DWORD n, DWORD *done, void *overlapped);
HANDLE CreateFileA(const char *path, DWORD access, DWORD share, void *security, DWORD how, DWORD flags, HANDLE tmpl);
int CloseHandle(HANDLE f);
DWORD SetFilePointer(HANDLE f, int low, int *high, DWORD whence);
DWORD GetFileSize(HANDLE f, DWORD *high);
void *VirtualAlloc(void *at, size_t n, DWORD type, DWORD protect);
HANDLE GetProcessHeap(void);
void *HeapAlloc(HANDLE heap, DWORD flags, size_t n);
void *HeapReAlloc(HANDLE heap, DWORD flags, void *p, size_t n);
int HeapFree(HANDLE heap, DWORD flags, void *p);
__declspec(noreturn) void ExitProcess(UINT code);
const char *GetCommandLineA(void);
int QueryPerformanceCounter(int64_t *count);
int QueryPerformanceFrequency(int64_t *per_second);
void Sleep(DWORD milliseconds);
uint16_t RegisterClassW(const WNDCLASSW *c);
HANDLE CreateWindowExW(DWORD ex, const WCHAR *cls, const WCHAR *title, DWORD style, int x, int y, int w, int h,
                       HANDLE parent, HANDLE menu, HANDLE instance, void *parameter);
int ShowWindow(HANDLE window, int how);
int PeekMessageW(MSG *m, HANDLE window, UINT first, UINT last, UINT remove);
typedef struct {
    unsigned short page, usage;
    UINT flags;
    HANDLE window;
} RAWINPUTDEVICE;
int RegisterRawInputDevices(const RAWINPUTDEVICE *devices, UINT count, UINT size);
UINT GetRawInputData(LPARAM handle, UINT command, void *data, UINT *size, UINT header);
int ClipCursor(const void *rect);
int TranslateMessage(const MSG *m);
LRESULT DispatchMessageW(const MSG *m);
LRESULT DefWindowProcW(HANDLE window, UINT message, WPARAM wparam, LPARAM lparam);
void PostQuitMessage(int code);
HANDLE GetDC(HANDLE window);
int StretchDIBits(HANDLE dc, int x, int y, int w, int h, int from_x, int from_y, int from_w, int from_h,
                  const void *bits, const BITMAPINFOHEADER *info, UINT usage, DWORD operation);
