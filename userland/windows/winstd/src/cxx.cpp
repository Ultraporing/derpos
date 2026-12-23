// C++ exceptions with the tables Microsoft's compiler writes. build.rs compiles this file twice: as cxx3 with the
// tables of __CxxFrameHandler3 and as cxx4 with the compressed ones of __CxxFrameHandler4. No header is included.

extern "C" void cxx_note(const char *what, long long value);
extern "C" int __cdecl __uncaught_exceptions();
extern "C" void __stdcall RaiseException(unsigned long, unsigned long, unsigned long, const unsigned long long *);

namespace {

struct Guard {
    int id;
    explicit Guard(int id) : id(id) {}
    ~Guard() { cxx_note("destroyed", id); }
};

// an exception object that counts its copies and its end
struct Counted {
    int value;
    static int alive;
    explicit Counted(int value) : value(value) { alive++; }
    Counted(const Counted &other) : value(other.value) { alive++; }
    virtual ~Counted() { alive--; }
};
int Counted::alive = 0;

struct Base { virtual ~Base() {} int base = 1; };
struct Left : virtual Base { int left = 2; };
struct Right : virtual Base { int right = 3; };
struct Both : Left, Right { int both = 4; };

struct First { int first = 10; };
struct Second { int second = 20; };
struct Pair : First, Second {};

__declspec(noinline) void raise(int kind) {
    Guard guard(1);
    static Pair pair;
    static const int constant = 77;
    switch (kind) {
    case 0: throw 42;
    case 1: throw 43L;
    case 2: throw Counted(44);
    case 3: throw Both();
    case 4: throw &pair;
    case 5: throw &constant;
    case 6: throw "text";
    case 7: throw 1.5;
    }
    cxx_note("nothing thrown", kind);
}

__declspec(noinline) void types(int kind) {
    Guard outer(2);
    try {
        Guard inner(3);
        raise(kind);
    } catch (int value) {
        cxx_note("int", value);
    } catch (long &value) {
        cxx_note("long by reference", value);
    } catch (Counted value) {
        cxx_note("class by value", value.value);
        cxx_note("alive", Counted::alive);
    } catch (const Base &value) {
        cxx_note("virtual base", value.base);
    } catch (Second *value) {
        cxx_note("pointer to second base", value->second);
    } catch (int *) {
        cxx_note("wrong: pointer without const", 0);
    } catch (const int *value) {
        cxx_note("pointer to const", *value);
    } catch (...) {
        cxx_note("anything", kind);
    }
}

// a throw in a catch block, one in a function the catch block calls, and both leave to a try around
__declspec(noinline) int nested(int kind) {
    Guard outer(4);
    try {
        Guard middle(5);
        try {
            Guard inner(6);
            throw Counted(1);
        } catch (Counted &first) {
            Guard local(7);
            cxx_note("first", first.value);
            if (kind == 1) throw 2;
            if (kind == 2) throw;
            if (kind == 3) {
                try {
                    Guard deep(8);
                    raise(1);
                } catch (long value) {
                    cxx_note("in the catch block", value);
                    cxx_note("alive", Counted::alive);
                    first.value = 9;
                }
                throw;
            }
            if (kind == 4) return 100;
        }
        cxx_note("after the inner try", kind);
    } catch (int value) {
        cxx_note("second int", value);
        return value;
    } catch (Counted &again) {
        cxx_note("again", again.value);
        cxx_note("alive", Counted::alive);
        return again.value + 200;
    }
    return 0;
}

__declspec(noinline) void rethrow_from_function() { throw; }

__declspec(noinline) int loop() {
    int sum = 0;
    for (int i = 0; i < 1000; i++) {
        try {
            if (i % 2) throw i;
            sum++;
        } catch (int value) {
            if (value % 3 == 0) continue;
            sum += value;
        }
    }
    return sum;
}

struct Watcher {
    ~Watcher() {
        cxx_note("uncaught in the destructor", __uncaught_exceptions());
        try {
            throw 5;
        } catch (int value) {
            cxx_note("thrown and caught in the destructor", value);
        }
    }
};

struct Member { Guard one, two; Member() : one(21), two(22) { throw 6; } };

int deep(int n) {
    Guard guard(n);
    if (n == 0) throw 7;
    return deep(n - 1) + 1;
}

template <class F> void expect_int(const char *name, F run) {
    try {
        run();
        cxx_note("wrong: no exception", 0);
    } catch (int value) {
        cxx_note(name, value);
    }
}

} // namespace

#define JOIN(a, b) a##b
#define NAME(a, b) JOIN(a, b)

extern "C" void RUN() {
    for (int kind = 0; kind <= 8; kind++) types(kind);
    for (int kind = 0; kind <= 4; kind++) cxx_note("nested gives", nested(kind));
    cxx_note("alive in the end", Counted::alive);
    expect_int("rethrown by a function", [] { try { throw 8; } catch (...) { rethrow_from_function(); } });
    cxx_note("loop", loop());
    expect_int("after the destructor", [] { Watcher watcher; throw 9; });
    expect_int("from a constructor", [] { Member member; });
    expect_int("from below", [] { deep(3); });
    cxx_note("uncaught in the end", __uncaught_exceptions());
}

// a structured exception passes C++ frames: catch (...) does not take it (/EHsc)
extern "C" void NAME(RUN, _foreign)() {
    try {
        Guard guard(30);
        // through a pointer: the compiler takes a function of C for one that never throws
        static void (*volatile raise_it)() = [] { RaiseException(0xE0000020, 0, 0, nullptr); };
        raise_it();
    } catch (...) {
        cxx_note("wrong: caught a structured exception", 0);
    }
}

// the exception must not leave a noexcept function: the program ends
extern "C" void NAME(RUN, _noexcept)() noexcept {
    raise(0);
}
