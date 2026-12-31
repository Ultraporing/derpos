// A 32 bit console program built by Microsoft's compiler with its static C runtime (cl /MT), for the regression test
// (tools/derptool/src/c32.rs). The C runtime's start-up and the functions below show what such a program needs.
#include <intrin.h>
#include <process.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <windows.h>

static int compare(const void *a, const void *b) {
    return *(const int *)a - *(const int *)b;
}

static void at_exit(void) {
    printf("c32: atexit ran\n");
}

static CRITICAL_SECTION section;
static int total;
static __declspec(thread) int mine = 3;

// each thread has its own `mine` and its own C runtime data
static unsigned __stdcall worker(void *number) {
    mine += (int)(INT_PTR)number;
    for (int i = 0; i < 100; i++) {
        EnterCriticalSection(&section);
        total++;
        LeaveCriticalSection(&section);
    }
    char text[16];
    sprintf(text, "%d", mine);
    return atoi(text);
}

static int threads(void) {
    HANDLE handles[4];
    DWORD codes = 0, code;
    InitializeCriticalSection(&section);
    for (int i = 0; i < 4; i++) {
        handles[i] = (HANDLE)_beginthreadex(NULL, 0, worker, (void *)(INT_PTR)i, 0, NULL);
        if (!handles[i]) return 0;
    }
    if (WaitForMultipleObjects(4, handles, TRUE, INFINITE) != WAIT_OBJECT_0) return 0;
    for (int i = 0; i < 4; i++) {
        if (GetExitCodeThread(handles[i], &code)) codes += code;
        CloseHandle(handles[i]);
    }
    DeleteCriticalSection(&section);
    return total == 400 && codes == 18 && mine == 3;
}

// The registers beyond the general ones: the upper halves of YMM survive an exception whose handler clears them and
// are what the handler writes into the CONTEXT, and debug registers stop the program.
static volatile LONG hits, calls, watched, write_into_context;

static LONG CALLBACK on_exception(EXCEPTION_POINTERS *pointers) {
    CONTEXT *context = pointers->ContextRecord;
    DWORD code = pointers->ExceptionRecord->ExceptionCode, length = 0;
    if (code == EXCEPTION_ACCESS_VIOLATION) {
        __asm vzeroupper
        __asm pcmpeqd xmm6, xmm6
        if (write_into_context) {
            DWORD *upper = (DWORD *)LocateXStateFeature(context, XSTATE_AVX, &length);
            if (upper && length == 128)
                upper[6 * 4] = 0x5555;
        }
        context->Eip += 2; // mov eax, [ecx]
    } else if (code == EXCEPTION_SINGLE_STEP) {
        // the x87 and XMM registers are in the CONTEXT, in both forms
        if ((context->ContextFlags & (CONTEXT_FLOATING_POINT | CONTEXT_EXTENDED_REGISTERS)) !=
                (CONTEXT_FLOATING_POINT | CONTEXT_EXTENDED_REGISTERS) ||
            (context->FloatSave.ControlWord & 0xFFFF) == 0)
            return EXCEPTION_CONTINUE_SEARCH;
        hits++;
        context->EFlags |= 0x10000; // RF
    } else {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    return EXCEPTION_CONTINUE_EXECUTION;
}

static int upper_half(LONG write) {
    unsigned input[8] = {1, 2, 3, 4, 5, 6, 7, 8}, output[8] = {0};
    write_into_context = write;
    __asm {
        vmovdqu ymm6, input
        xor ecx, ecx
        mov eax, [ecx]
        vmovdqu output, ymm6
        vzeroupper
    }
    return output[0] == 1 && output[4] == (write ? 0x5555u : 5u) && output[5] == 6;
}

static __declspec(noinline) void counted(void) {
    calls++;
}

static int registers(void) {
    int leaf[4], ok = 1;
    CONTEXT context = {0};
    void *handler = AddVectoredExceptionHandler(1, on_exception);
    __cpuid(leaf, 1);
    if (leaf[2] >> 28 & 1 && leaf[2] >> 27 & 1)
        ok = upper_half(0) && upper_half(1);
    context.ContextFlags = CONTEXT_DEBUG_REGISTERS;
    context.Dr0 = (DWORD)&watched;
    context.Dr1 = (DWORD)counted;
    context.Dr7 = 1 | 1 << 2 | 0xD << 16; // slot 0: writes of 4 bytes, slot 1: execution
    ok &= SetThreadContext(GetCurrentThread(), &context) != 0;
    watched = 1;
    counted();
    ok &= hits == 2 && calls == 1 && GetThreadContext(GetCurrentThread(), &context) && context.Dr1 == (DWORD)counted;
    context.Dr7 = 0;
    ok &= SetThreadContext(GetCurrentThread(), &context) != 0;
    watched = 2;
    RemoveVectoredExceptionHandler(handler);
    return ok && hits == 2;
}

// Other threads' registers. A new thread starts in a stub (RtlUserThreadStart) with its function in EAX and the
// parameter in EBX, where they may be changed.
static volatile LONG reached;

static DWORD WINAPI never(void *parameter) {
    reached = 1;
    return 0;
}

static DWORD WINAPI instead(void *parameter) {
    reached = (LONG)(INT_PTR)parameter;
    return 0;
}

static DWORD WINAPI spinning(void *parameter) {
    for (;;)
        YieldProcessor();
}

static int contexts(void) {
    CONTEXT context = {0};
    HANDLE thread = CreateThread(NULL, 0, never, (void *)41, CREATE_SUSPENDED, NULL);
    int ok;
    context.ContextFlags = CONTEXT_FULL;
    ok = thread && GetThreadContext(thread, &context) && context.Eax == (DWORD)never && context.Ebx == 41;
    context.Eax = (DWORD)instead;
    ok &= SetThreadContext(thread, &context) && ResumeThread(thread) == 1;
    ok &= WaitForSingleObject(thread, 20000) == 0 && reached == 41;
    CloseHandle(thread);
    // one stays suspended when the program ends: it ends quietly, and the exit code stays
    thread = CreateThread(NULL, 0, spinning, NULL, 0, NULL);
    Sleep(20);
    return ok && thread && SuspendThread(thread) == 0;
}

int main(int argc, char **argv) {
    atexit(at_exit);
    printf("c32: hello %d %.3f %lld %s\n", 42, 2.5, 1234567890123LL, argc > 1 ? argv[1] : "-");

    char *block = malloc(100000);
    if (!block) return 1;
    memset(block, 7, 100000);
    block = realloc(block, 300000);
    if (!block) return 1;
    int numbers[] = {5, 3, 9, 1, 7};
    qsort(numbers, 5, sizeof numbers[0], compare);
    printf("c32: heap %d sorted %d%d%d%d%d\n", block[99999], numbers[0], numbers[1], numbers[2], numbers[3],
           numbers[4]);
    free(block);

    FILE *file = fopen("C32.TXT", "w");
    if (!file) return 2;
    fprintf(file, "line %d\n", 123);
    fclose(file);
    char text[32] = "";
    long length = 0;
    file = fopen("C32.TXT", "r");
    if (!file) return 3;
    fseek(file, 0, SEEK_END);
    length = ftell(file);
    fseek(file, 0, SEEK_SET);
    fgets(text, sizeof text, file);
    fclose(file);
    remove("C32.TXT");
    printf("c32: file %ld %s", length, text);
    printf("c32: gone %d\n", fopen("C32.TXT", "r") == NULL);
    printf("c32: threads %s\n", threads() ? "ok" : "BROKEN");
    printf("c32: registers %s\n", registers() ? "ok" : "BROKEN");
    printf("c32: contexts %s\n", contexts() ? "ok" : "BROKEN");
    return 7;
}
