// A 32 bit program built by Microsoft's compiler for the regression test of Winsock (#312): the structures that differ
// from the 64 bit ones (WSADATA, fd_set, WSAPOLLFD, addrinfo, hostent, WSABUF, event handles) and, linked against
// WSOCK32, imports by number. Loopback only.
#include <winsock2.h>
#include <ws2tcpip.h>
#include <mswsock.h>
#include <stdio.h>
#include <string.h>
#pragma comment(lib, "ws2_32.lib")
#pragma comment(lib, "user32.lib")

static void said(const char *what, int ok) {
    printf("c32net: %s %s\n", what, ok ? "ok" : "failed");
}

static int names(void) {
    struct addrinfo hints = {0}, *found = 0;
    hints.ai_family = AF_INET;
    hints.ai_socktype = SOCK_STREAM;
    hints.ai_flags = AI_CANONNAME;
    if (getaddrinfo("localhost", "80", &hints, &found) || !found) return 0;
    struct sockaddr_in *at = (struct sockaddr_in *)found->ai_addr;
    int ok = found->ai_addrlen == 16 && at->sin_port == htons(80) && at->sin_addr.s_addr == htonl(INADDR_LOOPBACK) &&
             !found->ai_next && !strcmp(found->ai_canonname, "localhost");
    freeaddrinfo(found);
    struct hostent *host = gethostbyname("localhost");
    return ok && host && host->h_length == 4 && *(unsigned *)host->h_addr_list[0] == htonl(INADDR_LOOPBACK) &&
           !host->h_aliases[0] && !strcmp(inet_ntoa(at->sin_addr), "127.0.0.1");
}

static int sockets(void) {
    struct sockaddr_in address = {0};
    int length = sizeof address;
    SOCKET server = socket(AF_INET, SOCK_STREAM, 0), client = socket(AF_INET, SOCK_STREAM, 0);
    address.sin_family = AF_INET;
    address.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    if (bind(server, (struct sockaddr *)&address, sizeof address) || listen(server, 1) ||
        getsockname(server, (struct sockaddr *)&address, &length) ||
        connect(client, (struct sockaddr *)&address, sizeof address))
        return 0;
    fd_set set;
    struct timeval wait = {2, 0};
    FD_ZERO(&set);
    FD_SET(server, &set);
    if (select(0, &set, 0, 0, &wait) != 1 || !FD_ISSET(server, &set)) return 0;
    SOCKET peer = accept(server, (struct sockaddr *)&address, &length);
    if (peer == INVALID_SOCKET || address.sin_addr.s_addr != htonl(INADDR_LOOPBACK)) return 0;

    WSABUF parts[2] = {{2, "ab"}, {3, "cde"}};
    DWORD moved = 0, flags = 0;
    if (WSASend(client, parts, 2, &moved, 0, 0, 0) || moved != 5) return 0;
    WSAPOLLFD polled = {peer, POLLIN, 0};
    if (WSAPoll(&polled, 1, 2000) != 1 || !(polled.revents & POLLIN)) return 0;
    char first[4] = "", second[4] = "";
    WSABUF into[2] = {{2, first}, {3, second}};
    if (WSARecv(peer, into, 2, &moved, &flags, 0, 0) || moved != 5 || memcmp(first, "ab", 2) ||
        memcmp(second, "cde", 3))
        return 0;

    DWORD timeout = 50, got = 0;
    int size = sizeof got;
    setsockopt(peer, SOL_SOCKET, SO_RCVTIMEO, (char *)&timeout, sizeof timeout);
    getsockopt(peer, SOL_SOCKET, SO_RCVTIMEO, (char *)&got, &size);
    if (got < 50 || recv(peer, first, 1, 0) != -1 || WSAGetLastError() != WSAETIMEDOUT) return 0;

    WSAEVENT event = WSACreateEvent();
    WSANETWORKEVENTS happened;
    WSAEventSelect(peer, event, FD_READ | FD_CLOSE);
    send(client, "z", 1, 0);
    if (WSAWaitForMultipleEvents(1, &event, FALSE, 2000, FALSE) != WSA_WAIT_EVENT_0 ||
        WSAEnumNetworkEvents(peer, event, &happened) || happened.lNetworkEvents != FD_READ)
        return 0;
    closesocket(client);
    closesocket(peer);
    closesocket(server);
    return WSACloseEvent(event) && !__WSAFDIsSet(client, &set);
}

static int routine_calls;
static DWORD routine_bytes;

static void CALLBACK done(DWORD error, DWORD bytes, LPWSAOVERLAPPED ov, DWORD flags) {
    routine_calls += !error && ov && !flags;
    routine_bytes += bytes;
}

// Overlapped I/O: events, completion routines, a completion port and the extensions, with 32 bit structures.
static int overlapped(void) {
    struct sockaddr_in address = {0};
    int length = sizeof address;
    SOCKET server = socket(AF_INET, SOCK_STREAM, 0), client = socket(AF_INET, SOCK_STREAM, 0);
    SOCKET peer = socket(AF_INET, SOCK_STREAM, 0);
    address.sin_family = AF_INET;
    address.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    if (bind(server, (struct sockaddr *)&address, sizeof address) || listen(server, 1) ||
        getsockname(server, (struct sockaddr *)&address, &length))
        return 1;

    GUID accept_guid = WSAID_ACCEPTEX, connect_guid = WSAID_CONNECTEX;
    LPFN_ACCEPTEX accept_ex = 0;
    LPFN_CONNECTEX connect_ex = 0;
    DWORD n = 0;
    if (WSAIoctl(server, SIO_GET_EXTENSION_FUNCTION_POINTER, &accept_guid, sizeof accept_guid, &accept_ex,
                 sizeof accept_ex, &n, 0, 0) ||
        WSAIoctl(server, SIO_GET_EXTENSION_FUNCTION_POINTER, &connect_guid, sizeof connect_guid, &connect_ex,
                 sizeof connect_ex, &n, 0, 0))
        return 2;
    HANDLE port = CreateIoCompletionPort(INVALID_HANDLE_VALUE, 0, 0, 0);
    if (!port || CreateIoCompletionPort((HANDLE)server, port, 1, 0) != port ||
        CreateIoCompletionPort((HANDLE)client, port, 2, 0) != port)
        return 3;
    static char buffer[16 + 16 + 32];
    OVERLAPPED waiting = {0}, connecting = {0};
    struct sockaddr_in any = {0};
    any.sin_family = AF_INET;
    if (accept_ex(server, peer, buffer, 16, 32, 32, &n, &waiting) ||
        WSAGetLastError() != ERROR_IO_PENDING || bind(client, (struct sockaddr *)&any, sizeof any))
        return 4;
    if (!connect_ex(client, (struct sockaddr *)&address, sizeof address, "early", 5, &n, &connecting) &&
        WSAGetLastError() != ERROR_IO_PENDING)
        return 5;
    for (int i = 0; i < 2; i++) {
        DWORD bytes = 0;
        ULONG_PTR key = 0;
        OVERLAPPED *ov = 0;
        if (!GetQueuedCompletionStatus(port, &bytes, &key, &ov, 5000) || bytes != 5 || (key != 1 && key != 2)) return 6;
    }
    OVERLAPPED_ENTRY entries[2];
    ULONG removed = 0;
    if (!PostQueuedCompletionStatus(port, 3, 4, &waiting) ||
        !GetQueuedCompletionStatusEx(port, entries, 2, &removed, 1000, FALSE) || removed != 1 ||
        entries[0].lpCompletionKey != 4 || entries[0].lpOverlapped != &waiting ||
        entries[0].dwNumberOfBytesTransferred != 3)
        return 7;

    // an event, asked for with GetOverlappedResult and WaitForMultipleObjectsEx
    HANDLE event = CreateEventW(0, TRUE, FALSE, 0);
    OVERLAPPED ov = {0};
    ov.hEvent = event;
    char got[8] = "";
    if (ReadFile((HANDLE)peer, got, 8, 0, &ov) || GetLastError() != ERROR_IO_PENDING) return 8;
    if (send(client, "abc", 3, 0) != 3 || WaitForMultipleObjectsEx(1, &event, FALSE, 5000, TRUE) != 0) return 9;
    DWORD bytes = 0, flags = 0;
    if (!GetOverlappedResult((HANDLE)peer, &ov, &bytes, FALSE) || bytes != 3 || memcmp(got, "abc", 3)) return 10;
    if (!WSAGetOverlappedResult(peer, &ov, &bytes, TRUE, &flags) || bytes != 3) return 11;

    // completion routines: WSARecv in an alertable sleep, and in WSAWaitForMultipleEvents
    WSABUF into = {8, got};
    WSAOVERLAPPED own = {0};
    for (int round = 0; round < 2; round++) {
        flags = 0;
        if (WSARecv(peer, &into, 1, 0, &flags, &own, done) != -1 || WSAGetLastError() != WSA_IO_PENDING) return 12;
        send(client, "de", 2, 0);
        if (round == 0 ? SleepEx(5000, TRUE) != WAIT_IO_COMPLETION
                       : (ResetEvent(event),
                          WSAWaitForMultipleEvents(1, &event, FALSE, 5000, TRUE) != WSA_WAIT_IO_COMPLETION))
            return 13;
    }
    if (routine_calls != 2 || routine_bytes != 4) return 14;
    if (WSARecv(peer, &into, 1, 0, &flags, &ov, 0) != -1 || !CancelIoEx((HANDLE)peer, &ov) ||
        WSAGetOverlappedResult(peer, &ov, &bytes, TRUE, &flags) || WSAGetLastError() != ERROR_OPERATION_ABORTED)
        return 15;
    // an alertable wait of a port that ran a routine fails with WAIT_IO_COMPLETION
    flags = 0;
    if (WSARecv(peer, &into, 1, 0, &flags, &own, done) != -1 || WSAGetLastError() != WSA_IO_PENDING) return 16;
    send(client, "fg", 2, 0);
    SetLastError(0);
    if (GetQueuedCompletionStatusEx(port, entries, 2, &removed, 5000, TRUE) || GetLastError() != WAIT_IO_COMPLETION ||
        routine_calls != 3)
        return 17;
    closesocket(client);
    closesocket(peer);
    closesocket(server);
    CloseHandle(port);
    CloseHandle(event);
    return 0;
}

// WSAAsyncSelect with a window of a 32 bit program: needs the desktop.
static int notices(void) {
    WNDCLASSW class = {0};
    class.lpfnWndProc = DefWindowProcW;
    class.lpszClassName = L"c32net";
    RegisterClassW(&class);
    HWND window = CreateWindowExW(0, L"c32net", L"c32net", 0, 0, 0, 10, 10, 0, 0, 0, 0);
    struct sockaddr_in address = {0};
    int length = sizeof address;
    SOCKET server = socket(AF_INET, SOCK_STREAM, 0), client = socket(AF_INET, SOCK_STREAM, 0);
    address.sin_family = AF_INET;
    address.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    if (!window || bind(server, (struct sockaddr *)&address, sizeof address) || listen(server, 1) ||
        getsockname(server, (struct sockaddr *)&address, &length) ||
        WSAAsyncSelect(server, window, WM_APP, FD_ACCEPT) ||
        connect(client, (struct sockaddr *)&address, sizeof address))
        return 0;
    MSG message;
    for (int i = 0; i < 200; i++) {
        if (PeekMessageW(&message, window, WM_APP, WM_APP, PM_REMOVE) && message.message == WM_APP) {
            int ok = message.wParam == server && WSAGETSELECTEVENT(message.lParam) == FD_ACCEPT &&
                     !WSAGETSELECTERROR(message.lParam);
            closesocket(client);
            closesocket(server);
            DestroyWindow(window);
            return ok;
        }
        Sleep(10);
    }
    return 0;
}

int main(int argc, char **argv) {
    if (argc > 1) {
        WSADATA started;
        if (!strcmp(argv[1], "notices") && !WSAStartup(MAKEWORD(2, 2), &started)) said("notices", notices());
        return 0;
    }
    WSADATA data;
    int started = !WSAStartup(MAKEWORD(2, 2), &data) && data.wVersion == MAKEWORD(2, 2) && !data.szDescription[0];
    said("start", started);
    said("names", names());
    said("sockets", sockets());
    int failed = overlapped();
    if (failed) printf("c32net: overlapped step %d, error %d\n", failed, WSAGetLastError());
    said("overlapped", !failed);
    WSACleanup();
    return 0;
}
