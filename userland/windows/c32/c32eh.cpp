// Exceptions of a 32 bit program built by Microsoft's compiler (cl /MT /EHsc), for the regression test
// (tools/derptool/src/c32.rs): __try/__except/__finally, CPU faults, C++ exceptions and what nobody handles.
#include <float.h>
#include <process.h>
#include <stdexcept>
#include <stdio.h>
#include <string.h>
#include <windows.h>

static volatile int zero;
static int *volatile nowhere;
static int cleaned;

struct Counted {
    ~Counted() {
        cleaned++;
    }
};

static int raised(void) {
    int seen = 0;
    ULONG_PTR arguments[2] = {4, 5};
    __try {
        RaiseException(0xE0000001, 0, 2, arguments);
    } __except (GetExceptionCode() == 0xE0000001 &&
                        GetExceptionInformation()->ExceptionRecord->ExceptionInformation[1] == 5
                    ? EXCEPTION_EXECUTE_HANDLER
                    : EXCEPTION_CONTINUE_SEARCH) {
        seen = 1;
    }
    return seen;
}

static void finally_inside(int *ran) {
    __try {
        RaiseException(0xE0000002, 0, 0, NULL);
    } __finally {
        *ran += AbnormalTermination() ? 1 : 100;
    }
}

static int finally(void) {
    int ran = 0;
    __try {
        finally_inside(&ran);
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        ran += 10;
    }
    return ran;
}

static int continued(void) {
    int after = 0;
    __try {
        RaiseException(0xE0000003, 0, 0, NULL);
        after = 1;
    } __except (EXCEPTION_CONTINUE_EXECUTION) {
    }
    return after;
}

static DWORD fault(int which) {
    DWORD code = 0;
    __try {
        if (which == 0) *nowhere = 1;
        else if (which == 1) zero = 5 / zero;
        else if (which == 2) __debugbreak();
        else ((void (*)(void))nowhere)();
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        code = GetExceptionCode();
    }
    return code;
}

// the filter makes the pointer good and the instruction runs again
static int place;
static int *volatile target;

static int repair(EXCEPTION_POINTERS *info) {
    if (info->ExceptionRecord->ExceptionCode != EXCEPTION_ACCESS_VIOLATION) return EXCEPTION_CONTINUE_SEARCH;
    target = &place;
    info->ContextRecord->Eax = info->ContextRecord->Ecx = info->ContextRecord->Edx = (DWORD)&place;
    return EXCEPTION_CONTINUE_EXECUTION;
}

static int repaired(void) {
    __try {
        __asm {
            xor eax, eax
            mov dword ptr [eax], 7
        }
    } __except (repair(GetExceptionInformation())) {
    }
    return place == 7;
}

static int vectored_count;

static LONG CALLBACK vectored(EXCEPTION_POINTERS *info) {
    if (info->ExceptionRecord->ExceptionCode != 0xE0000004) return EXCEPTION_CONTINUE_SEARCH;
    vectored_count++;
    return EXCEPTION_CONTINUE_EXECUTION;
}

static void thrower(int what) {
    Counted counted;
    if (what == 0) throw 42;
    if (what == 1) throw std::runtime_error("broken");
    if (what == 2) throw "text";
    throw Counted();
}

static int cxx(void) {
    int seen = 0;
    try {
        thrower(0);
    } catch (int value) {
        seen += value == 42;
    }
    try {
        thrower(1);
    } catch (const std::exception &error) {
        seen += strcmp(error.what(), "broken") == 0;
    }
    try {
        thrower(2);
    } catch (int) {
    } catch (...) {
        seen++;
    }
    // thrown again from the catch block, and another one thrown inside one
    try {
        try {
            thrower(0);
        } catch (int) {
            try {
                thrower(2);
            } catch (const char *text) {
                seen += strcmp(text, "text") == 0;
            }
            throw;
        }
    } catch (int value) {
        seen += value == 42;
    }
    return seen;
}

static int deep(int levels) {
    Counted counted;
    if (levels == 0) throw levels;
    return deep(levels - 1) + 1;
}

static unsigned __stdcall worker(void *) {
    unsigned caught = 0;
    for (int i = 0; i < 50; i++) {
        try {
            deep(5);
        } catch (int) {
            caught++;
        }
        caught += fault(0) == EXCEPTION_ACCESS_VIOLATION;
    }
    return caught;
}

static int threads(void) {
    HANDLE handles[3];
    int good = 0;
    for (int i = 0; i < 3; i++) handles[i] = (HANDLE)_beginthreadex(NULL, 0, worker, NULL, 0, NULL);
    for (int i = 0; i < 3; i++) {
        DWORD code = 0;
        WaitForSingleObject(handles[i], INFINITE);
        GetExitCodeThread(handles[i], &code);
        good += code == 100;
    }
    return good;
}

static LONG WINAPI last_resort(EXCEPTION_POINTERS *info) {
    printf("c32eh: filter saw %lx\n", info->ExceptionRecord->ExceptionCode);
    fflush(stdout);
    return EXCEPTION_EXECUTE_HANDLER;
}

int main(int argc, char **argv) {
    if (argc > 1) {
        printf("c32eh: about to %s\n", argv[1]);
        fflush(stdout);
        if (!strcmp(argv[1], "throw")) throw 1;
        if (!strcmp(argv[1], "filter")) SetUnhandledExceptionFilter(last_resort);
        if (!strcmp(argv[1], "raise") || !strcmp(argv[1], "filter")) RaiseException(0xE0000005, 0, 0, NULL);
        else *nowhere = 1;
        printf("c32eh: NOT STOPPED\n");
        return 1;
    }
    printf("c32eh: raise %d finally %d continue %d\n", raised(), finally(), continued());
    printf("c32eh: faults %lx %lx %lx %lx\n", fault(0), fault(1), fault(2), fault(3));
    printf("c32eh: repaired %d\n", repaired());
    void *handler = AddVectoredExceptionHandler(1, vectored);
    RaiseException(0xE0000004, 0, 0, NULL);
    printf("c32eh: vectored %d %lu\n", vectored_count, RemoveVectoredExceptionHandler(handler));
    int seen = cxx();
    printf("c32eh: c++ %d\n", seen);
    cleaned = 0;
    try {
        deep(20);
    } catch (int) {
        printf("c32eh: destructors %d\n", cleaned);
    }
    printf("c32eh: threads %d\n", threads());
    return 7;
}
