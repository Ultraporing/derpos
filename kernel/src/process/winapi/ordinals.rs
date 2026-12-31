//! Imports by ordinal: the well-known numbers of the system's DLLs, and the name of a stub for the rest.

/// The function a well-known ordinal of a system DLL stands for (`stem` is the module name in lower case).
pub(in crate::process) fn known(stem: &str, ordinal: u64) -> Option<&'static str> {
    let table: &[(u64, &str)] = match stem {
        // wsock32 has three functions at other numbers
        "wsock32" if (10..=12).contains(&ordinal) => WSOCK32,
        "ws2_32" | "wsock32" => WS2_32,
        "oleaut32" => OLEAUT32,
        "comctl32" => &[(17, "InitCommonControls")],
        _ => return None,
    };
    table.iter().find(|(n, _)| *n == ordinal).map(|(_, name)| *name)
}

/// The name of the stub of an ordinal that has no known name: the DLL is part of it, so that the same number of two
/// DLLs does not share a stub.
pub(super) fn stub_name(stem: &str, ordinal: u64) -> alloc::string::String {
    alloc::format!("{stem}#{ordinal}")
}

static WS2_32: &[(u64, &str)] = &[
    (1, "accept"),
    (2, "bind"),
    (3, "closesocket"),
    (4, "connect"),
    (5, "getpeername"),
    (6, "getsockname"),
    (7, "getsockopt"),
    (8, "htonl"),
    (9, "htons"),
    (10, "ioctlsocket"),
    (11, "inet_addr"),
    (12, "inet_ntoa"),
    (13, "listen"),
    (14, "ntohl"),
    (15, "ntohs"),
    (16, "recv"),
    (17, "recvfrom"),
    (18, "select"),
    (19, "send"),
    (20, "sendto"),
    (21, "setsockopt"),
    (22, "shutdown"),
    (23, "socket"),
    (51, "gethostbyaddr"),
    (52, "gethostbyname"),
    (53, "getprotobyname"),
    (54, "getprotobynumber"),
    (55, "getservbyname"),
    (56, "getservbyport"),
    (57, "gethostname"),
    (101, "WSAAsyncSelect"),
    (102, "WSAAsyncGetHostByAddr"),
    (103, "WSAAsyncGetHostByName"),
    (104, "WSAAsyncGetProtoByName"),
    (105, "WSAAsyncGetProtoByNumber"),
    (106, "WSAAsyncGetServByName"),
    (107, "WSAAsyncGetServByPort"),
    (108, "WSACancelAsyncRequest"),
    (111, "WSAGetLastError"),
    (112, "WSASetLastError"),
    (115, "WSAStartup"),
    (116, "WSACleanup"),
    (151, "__WSAFDIsSet"),
];

static WSOCK32: &[(u64, &str)] = &[(10, "inet_addr"), (11, "inet_ntoa"), (12, "ioctlsocket")];

static OLEAUT32: &[(u64, &str)] = &[
    (2, "SysAllocString"),
    (3, "SysReAllocString"),
    (4, "SysAllocStringLen"),
    (5, "SysReAllocStringLen"),
    (6, "SysFreeString"),
    (7, "SysStringLen"),
    (8, "VariantInit"),
    (9, "VariantClear"),
    (10, "VariantCopy"),
    (11, "VariantCopyInd"),
    (12, "VariantChangeType"),
    (149, "SysStringByteLen"),
    (150, "SysAllocStringByteLen"),
];
