// Doom's picture and keys (i_video.h): a window, the 8 bit screen through the palette, scaled by two.
#include <stdlib.h>
#include <string.h>
#include "win.h"

#include "doomdef.h"
#include "d_event.h"
#include "d_main.h"
#include "i_system.h"
#include "i_video.h"
#include "v_video.h"

#define SCALE 2

static HANDLE window, dc;
static uint32_t colors[256];
static uint32_t picture[SCREENWIDTH * SCREENHEIGHT];

// Doom's key for a virtual key code; 0 for none
static int key_of(WPARAM vk) {
    switch (vk) {
    case 0x25: return KEY_LEFTARROW;
    case 0x26: return KEY_UPARROW;
    case 0x27: return KEY_RIGHTARROW;
    case 0x28: return KEY_DOWNARROW;
    case 0x1B: return KEY_ESCAPE;
    case 0x0D: return KEY_ENTER;
    case 0x09: return KEY_TAB;
    case 0x08: return KEY_BACKSPACE;
    case 0x10: return KEY_RSHIFT;
    case 0x11: return KEY_RCTRL;
    case 0x12: return KEY_RALT;
    case 0xBB: return KEY_EQUALS;
    case 0xBD: return KEY_MINUS;
    case 0xBC: return ',';
    case 0xBE: return '.';
    case 0x20: return ' ';
    }
    if (vk >= 'A' && vk <= 'Z')
        return (int)vk + 32;
    if (vk >= '0' && vk <= '9')
        return (int)vk;
    return 0;
}

static LRESULT window_proc(HANDLE w, UINT message, WPARAM wparam, LPARAM lparam) {
    // key down and up, also the "system" ones that Alt makes on Windows
    if (message == 0x100 || message == 0x101 || message == 0x104 || message == 0x105) {
        event_t event = {message & 1 ? ev_keyup : ev_keydown, key_of(wparam), 0, 0};
        if (event.data1)
            D_PostEvent(&event);
        return 0;
    }
    if (message == 0x10) // close
        I_Quit();
    return DefWindowProcW(w, message, wparam, lparam);
}

void I_InitGraphics(void) {
    static const WCHAR name[] = {'D', 'o', 'o', 'm', 0};
    if (window)
        return;
    WNDCLASSW c = {0};
    c.proc = window_proc;
    c.name = name;
    RegisterClassW(&c);
    // the outer size: frame and title bar around a client area of 640x400
    window = CreateWindowExW(0, name, name, 0x10CA0000, 40, 40, SCREENWIDTH * SCALE + 16, SCREENHEIGHT * SCALE + 39,
                             0, 0, 0, 0);
    if (!window)
        I_Error("no window (Doom needs the desktop: start it after 'gui')");
    ShowWindow(window, 5);
    dc = GetDC(window);
}

void I_ShutdownGraphics(void) {}

void I_StartFrame(void) {}

void I_StartTic(void) {
    MSG m;
    while (window && PeekMessageW(&m, 0, 0, 0, 1)) {
        if (m.message == 0x12) // quit
            I_Quit();
        TranslateMessage(&m);
        DispatchMessageW(&m);
    }
}

void I_SetPalette(byte *palette) {
    for (int i = 0; i < 256; i++, palette += 3)
        colors[i] = (uint32_t)gammatable[usegamma][palette[0]] << 16 |
                    (uint32_t)gammatable[usegamma][palette[1]] << 8 | gammatable[usegamma][palette[2]];
}

void I_UpdateNoBlit(void) {}

void I_FinishUpdate(void) {
    static const BITMAPINFOHEADER info = {sizeof info, SCREENWIDTH, -SCREENHEIGHT, 1, 32, 0, 0, 0, 0, 0, 0};
    if (!window)
        return;
    for (int i = 0; i < SCREENWIDTH * SCREENHEIGHT; i++)
        picture[i] = colors[screens[0][i]];
    StretchDIBits(dc, 0, 0, SCREENWIDTH * SCALE, SCREENHEIGHT * SCALE, 0, 0, SCREENWIDTH, SCREENHEIGHT, picture, &info,
                  0, 0x00CC0020);
}

void I_ReadScreen(byte *to) { memcpy(to, screens[0], SCREENWIDTH * SCREENHEIGHT); }
void I_WaitVBL(int count) { Sleep((DWORD)(count * 1000 / 70)); }
void I_BeginRead(void) {}
void I_EndRead(void) {}
