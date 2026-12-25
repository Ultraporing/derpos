// A 32 bit console program built by Microsoft's compiler with its static C runtime (cl /MT), for the regression test
// (tools/derptool/src/c32.rs). The C runtime's start-up and the functions below show what such a program needs.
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
    return 7;
}
