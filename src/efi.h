/* Minimal UEFI definitions: only what DerpOS uses. Unused slots stay void*. */
#ifndef EFI_H
#define EFI_H

typedef unsigned long long UINT64, UINTN, EFI_STATUS;
typedef unsigned int UINT32;
typedef unsigned short CHAR16;
typedef void *EFI_HANDLE;

#define EFI_SUCCESS 0
#define EFI_ERROR(s) (((s) >> 63) != 0)
#define EfiLoaderCode 1
#define EfiLoaderData 2
#define EfiBootServicesCode 3
#define EfiBootServicesData 4
#define EfiRuntimeServicesCode 5
#define EfiRuntimeServicesData 6
#define EfiConventionalMemory 7
#define EfiUnusableMemory 8
#define EfiACPIReclaimMemory 9
#define EfiACPIMemoryNVS 10
#define EfiMemoryMappedIO 11
#define EfiMemoryMappedIOPortSpace 12
#define EfiPersistentMemory 14

typedef struct { UINT32 d1; unsigned short d2, d3; unsigned char d4[8]; } EFI_GUID;
typedef struct { UINT64 Signature; UINT32 Revision, HeaderSize, CRC32, Reserved; } EFI_TABLE_HEADER;

typedef struct {
    UINT32 Type;
    UINT64 PhysicalStart, VirtualStart, NumberOfPages, Attribute;
} EFI_MEMORY_DESCRIPTOR;

typedef struct {
    EFI_TABLE_HEADER Hdr;
    void *RaiseTPL, *RestoreTPL, *AllocatePages, *FreePages;
    EFI_STATUS (*GetMemoryMap)(UINTN *size, void *map, UINTN *key, UINTN *desc_size, UINT32 *desc_ver);
    void *unused1[21]; /* AllocatePool .. UnloadImage */
    EFI_STATUS (*ExitBootServices)(EFI_HANDLE image, UINTN key);
    void *unused2[10]; /* GetNextMonotonicCount .. LocateHandleBuffer */
    EFI_STATUS (*LocateProtocol)(EFI_GUID *guid, void *registration, void **iface);
} EFI_BOOT_SERVICES;

typedef struct {
    EFI_TABLE_HEADER Hdr;
    void *unused[10]; /* GetTime .. GetNextHighMonotonicCount */
    void (*ResetSystem)(int type, EFI_STATUS status, UINTN size, void *data);
} EFI_RUNTIME_SERVICES;

#define EfiResetCold 0
#define EfiResetShutdown 2

typedef struct EFI_TEXT_OUT {
    void *Reset;
    EFI_STATUS (*OutputString)(struct EFI_TEXT_OUT *self, CHAR16 *str);
} EFI_TEXT_OUT;

typedef struct {
    EFI_TABLE_HEADER Hdr;
    CHAR16 *FirmwareVendor;
    UINT32 FirmwareRevision;
    EFI_HANDLE ConsoleInHandle;
    void *ConIn;
    EFI_HANDLE ConsoleOutHandle;
    EFI_TEXT_OUT *ConOut;
    EFI_HANDLE StandardErrorHandle;
    void *StdErr;
    EFI_RUNTIME_SERVICES *RuntimeServices;
    EFI_BOOT_SERVICES *BootServices;
    UINTN NumberOfTableEntries;
    struct EFI_CONFIGURATION_TABLE *ConfigurationTable;
} EFI_SYSTEM_TABLE;

typedef struct EFI_CONFIGURATION_TABLE {
    EFI_GUID VendorGuid;
    void *VendorTable;
} EFI_CONFIGURATION_TABLE;

/* Configuration table entries pointing to the ACPI RSDP (UEFI spec 4.6) */
#define EFI_ACPI_20_TABLE_GUID {0x8868e871, 0xe4f1, 0x11d3, {0xbc,0x22,0x00,0x80,0xc7,0x3c,0x88,0x81}}
#define EFI_ACPI_10_TABLE_GUID {0xeb9d2d30, 0x2d88, 0x11d3, {0x9a,0x16,0x00,0x90,0x27,0x3f,0xc1,0x4d}}

typedef struct {
    UINT32 Version, HorizontalResolution, VerticalResolution;
    int PixelFormat; /* 0 = RGB, 1 = BGR, 2 = bitmask, 3 = no framebuffer */
    UINT32 PixelInformation[4];
    UINT32 PixelsPerScanLine;
} EFI_GOP_MODE_INFO;

typedef struct {
    UINT32 MaxMode, Mode;
    EFI_GOP_MODE_INFO *Info;
    UINTN SizeOfInfo;
    UINT64 FrameBufferBase;
    UINTN FrameBufferSize;
} EFI_GOP_MODE;

typedef struct {
    void *QueryMode, *SetMode, *Blt;
    EFI_GOP_MODE *Mode;
} EFI_GOP;

#define EFI_GOP_GUID {0x9042a9de, 0x23dc, 0x4a38, {0x96,0xfb,0x7a,0xde,0xd0,0x80,0x51,0x6a}}

#endif
