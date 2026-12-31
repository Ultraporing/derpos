// A 32 bit program built by Microsoft's compiler for the regression test of Winsock (#312): the structures that differ
// from the 64 bit ones (WSADATA, fd_set, WSAPOLLFD, addrinfo, hostent, WSABUF, event handles) and, linked against
// WSOCK32, imports by number. Loopback only.
#include <winsock2.h>
#include <ws2tcpip.h>
#include <stdio.h>
#include <string.h>
#pragma comment(lib, "ws2_32.lib")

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

int main(void) {
    WSADATA data;
    int started = !WSAStartup(MAKEWORD(2, 2), &data) && data.wVersion == MAKEWORD(2, 2) && !data.szDescription[0];
    said("start", started);
    said("names", names());
    said("sockets", sockets());
    WSACleanup();
    return 0;
}
