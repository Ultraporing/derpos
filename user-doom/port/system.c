// Doom's system interface (i_system.h), the program's entry, and sound and network as single player without sound.
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include "win.h"

#include "doomdef.h"
#include "doomstat.h"
#include "d_main.h"
#include "d_net.h"
#include "g_game.h"
#include "i_net.h"
#include "i_sound.h"
#include "i_system.h"
#include "i_video.h"
#include "m_argv.h"
#include "m_misc.h"
#include "sounds.h"

#define ZONE (16 * 1024 * 1024)

int _fltused = 0;

// settings of the Linux sound server and mouse that the settings table names
char *sndserver_filename;
int mb_used;

int usleep(unsigned microseconds) {
    Sleep((microseconds + 999) / 1000);
    return 0;
}

__declspec(noreturn) void exit(int code) { ExitProcess((UINT)code); }

void I_Init(void) { I_InitSound(); }

byte *I_ZoneBase(int *size) {
    *size = ZONE;
    byte *zone = VirtualAlloc(0, ZONE, 0x3000, 4);
    if (!zone)
        I_Error("no memory for the zone");
    return zone;
}

// time in tics of 1/35 s
int I_GetTime(void) {
    static int64_t start, per_second;
    int64_t now;
    QueryPerformanceCounter(&now);
    if (!per_second) {
        QueryPerformanceFrequency(&per_second);
        start = now;
    }
    return (int)((now - start) * TICRATE / per_second);
}

ticcmd_t *I_BaseTiccmd(void) {
    static ticcmd_t empty;
    return &empty;
}

byte *I_AllocLow(int length) {
    byte *p = VirtualAlloc(0, (size_t)length, 0x3000, 4);
    if (!p)
        I_Error("no memory for the screen");
    return p;
}

void I_Tactile(int on, int off, int total) {
    (void)on;
    (void)off;
    (void)total;
}

void I_Quit(void) {
    D_QuitNetGame();
    M_SaveDefaults();
    I_ShutdownGraphics();
    printf("doom: quit\n");
    exit(0);
}

void I_Error(char *error, ...) {
    va_list a;
    va_start(a, error);
    printf("Error: ");
    vprintf(error, a);
    printf("\n");
    va_end(a);
    exit(1);
}

extern doomcom_t *doomcom;

void I_InitNetwork(void) {
    doomcom = malloc(sizeof *doomcom);
    memset(doomcom, 0, sizeof *doomcom);
    doomcom->id = DOOMCOM_ID;
    doomcom->ticdup = 1;
    doomcom->numplayers = doomcom->numnodes = 1;
    netgame = false;
}

void I_NetCmd(void) {}

void I_InitSound(void) {}
void I_UpdateSound(void) {}
void I_SubmitSound(void) {}
void I_ShutdownSound(void) {}
void I_SetChannels(void) {}
// no sound yet: any data keeps Doom from warning that the effect is not loaded
int I_GetSfxLumpNum(sfxinfo_t *sfx) {
    static char silence;
    sfx->data = &silence;
    return 0;
}
int I_StartSound(int id, int vol, int sep, int pitch, int priority) {
    (void)id, (void)vol, (void)sep, (void)pitch, (void)priority;
    return 0;
}
void I_StopSound(int handle) { (void)handle; }
int I_SoundIsPlaying(int handle) {
    (void)handle;
    return 0;
}
void I_UpdateSoundParams(int handle, int vol, int sep, int pitch) {
    (void)handle, (void)vol, (void)sep, (void)pitch;
}
void I_InitMusic(void) {}
void I_ShutdownMusic(void) {}
void I_SetMusicVolume(int volume) { (void)volume; }
void I_PauseSong(int handle) { (void)handle; }
void I_ResumeSong(int handle) { (void)handle; }
int I_RegisterSong(void *data) {
    (void)data;
    return 1;
}
void I_PlaySong(int handle, int looping) { (void)handle, (void)looping; }
void I_StopSong(int handle) { (void)handle; }
void I_UnRegisterSong(int handle) { (void)handle; }

// the entry: the command line in words, then Doom
void start(void) {
    static char line[1024];
    static char *words[64];
    strncpy(line, GetCommandLineA(), sizeof line - 1);
    int n = 0;
    for (char *p = line; *p && n < 63;) {
        while (*p == ' ')
            p++;
        if (!*p)
            break;
        char end = *p == '"' ? '"' : ' ';
        p += end == '"';
        words[n++] = p;
        while (*p && *p != end)
            p++;
        if (*p)
            *p++ = 0;
    }
    myargc = n;
    myargv = words;
    D_DoomMain();
    exit(0);
}
