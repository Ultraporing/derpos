# Secure Boot

State of research and tests: December 2026. Everything marked "tested" was tested in QEMU
only (EDK2 SMM firmware, `edk2-x86_64-secure-code.fd`). **Nothing here has been tried on a
real PC.**

## What DerpOS provides
- The kernel is one UEFI application and loads no further code from disk, so one
  signature covers all of it.
- `derptool sign-efi` (`tools/derptool`, Rust, std only) signs it (Authenticode, SHA-256, RSA). `kernel\build.bat` signs automatically when `SB_KEY` and `SB_CERT` are set.
- An `.sbat` section (`derpos,1`), which shim requires. Raise the generation number in
  `kernel/src/secureboot.rs` only to revoke older builds after a security fix.
- The boot screen and the `secureboot` command show the firmware's `SecureBoot` and
  `SetupMode` variables. This is information only, not a security check.
- PE layout: 4 KiB section alignment, no section both writable and executable,
  `NX_COMPAT` set (the linker default). These match Microsoft's static
  [memory mitigation requirements][mitig]. The behaviour behind the `NX_COMPAT` claim has
  not been checked on firmware that enforces memory protection.

## Keys
Keys never belong in the repository (`.gitignore` excludes the usual extensions, which is
a safety net, not a guarantee). Create a signing key outside of it, for example with the
OpenSSL that comes with Git:

    openssl req -x509 -newkey rsa:2048 -sha256 -days 3650 -nodes -subj "/CN=DerpOS signing/" -keyout db.key -out db.pem
    openssl x509 -in db.pem -outform DER -out derpos.cer

    set SB_KEY=D:\keys\db.key
    set SB_CERT=D:\keys\db.pem
    kernel\build.bat

`-nodes` leaves the key unencrypted, which `derptool sign-efi` needs. Whoever obtains it can sign
code that every PC trusting `derpos.cer` will start: keep it offline or on an encrypted
drive. `derptool sign-efi` is not hardened against timing attacks and adds no timestamp.

## Test in QEMU
    cargo build --release --manifest-path tools\derptool\Cargo.toml
    tools\derptool\target\release\derptool sbtest kernel\target\x86_64-unknown-uefi\release\derpos.efi <empty work dir outside the repository>

The test needs `openssl` and edits the variable store itself (`derptool varstore <vars.fd>` lists one). From cmd or PowerShell Git's copy is usually not on `PATH`;
then name it, for example `set OPENSSL=C:\Program Files\Git\usr\bin\openssl.exe`.

It creates throwaway PK, KEK and db keys, writes them into a copy of the QEMU variable
store and checks: signed image boots; `reboot` and `shutdown` work; unsigned, tampered and
wrongly signed images are refused with `Access Denied`; the image still boots in setup
mode and on firmware without Secure Boot.

To try a release's shim stick by hand like on a PC with factory keys, enroll Microsoft's UEFI
CA 2011 (from Microsoft, `go.microsoft.com/fwlink/p/?linkid=321194`) as db with throwaway PK
and KEK, and boot the unpacked `DerpOS-secureboot-usb.zip` as a `fat:` drive with
`edk2-x86_64-secure-code.fd`:

    derptool varstore enroll F:\qemu\share\edk2-i386-vars.fd vars.fd PK.pem KEK.pem MicCorUEFCA2011.crt

### shim and MOK (tested by hand, not part of the script)
With Debian 13's `shim-signed` 1.51~1+deb13u1 (shim 16.1-2~deb13u1) and its MokManager,
package hashes checked against Debian's package index (fetched over HTTPS; the index's
GPG signature was not checked), and only Microsoft's UEFI CA in db:

| Case | Result |
|---|---|
| DerpOS signed with a key in MOK; db has only the 2011 CA | boots, reboot and shutdown work |
| same, db has only the 2023 CA | boots |
| key not enrolled | refused (`Verification failed: (0x1A) Security Violation`) |
| unsigned DerpOS | refused |
| signed, but `.sbat` section renamed | refused (the same file boots without shim) |
| enrolling `derpos.cer` in MokManager ("Enroll key from disk"), then reboot | boots |

That shim carries two Microsoft signatures (2011 and 2023 CA). `signtool verify` showed
only the first. Its header does **not** set `NX_COMPAT`.

## Signed releases
The files that a workflow builds carry a provenance statement, which `gh attestation verify <file> --repo
Ultraporing/derpos` checks: the Secure Boot files of releases from 0.19 on, and `BOOTX64.EFI` of nightly builds (the
`BOOTX64.EFI` of a version release is not built by a workflow and has none).

Since v0.17.0 the release workflow (`.github/workflows/release.yml`) adds two files. The
attached `BOOTX64.EFI` stays unsigned: Microsoft Defender's machine-learning detection
flagged the self-signed one (`Trojan:Win32/Wacatac.C!ml`, a false positive; the unsigned file
was clean), and a false-positive report would hold for one file only.

- `derpos.cer`: the certificate (public part) to enroll in MOK or append to db.
- `DerpOS-secureboot-usb.zip`: a ready USB stick folder for option A (no boot entry needed,
  the firmware starts `EFI\BOOT\BOOTX64.EFI` of a removable disk by itself): Debian 13's
  Microsoft-signed shim as `EFI\BOOT\BOOTX64.EFI`, its MokManager `mmx64.efi`, the signed
  DerpOS as `grubx64.efi` and `derpos.cer`. The two Debian packages are pinned by the
  SHA-256 from Debian's package index.

The key exists only as secrets of the GitHub environment `release` (branch `master` and
tags `v*`); the workflow checks that key and certificate belong together, verifies the
signature with `sbverify` and deletes the key file after use. There is no "Windows shim":
shim *is* the piece signed by Microsoft (its third-party UEFI CA). The Windows boot manager
is signed by a different Microsoft CA that only Microsoft's own loaders get.

## Booting on a real PC

### Before any of it
- Save the BitLocker recovery key of every encrypted volume somewhere outside the PC
  (`manage-bde -protectors -get C:` shows it, and whether PCR 7 is used).
- Know how to reach the firmware setup and how to restore the factory keys there.
- Try from a USB stick, selected in the one-time boot menu. Changing the permanent boot
  order can by itself trigger BitLocker recovery ([BitLocker FAQ][blfaq]).

### Option A: shim from a Linux distribution plus MOK (recommended)
The firmware keeps its factory keys. Microsoft's CA vouches for shim, and shim also
accepts what you enrolled as Machine Owner Key.

USB stick (FAT32):

    EFI\BOOT\BOOTX64.EFI   shimx64.efi.signed from Debian's shim-signed
    EFI\BOOT\mmx64.efi     mmx64.efi.signed from shim-helpers-amd64-signed
    EFI\BOOT\grubx64.efi   DerpOS, signed with your key (shim starts this name)
    derpos.cer             your certificate

Get the two Debian files from official packages and check their hashes.

First start: `Verification failed` -> OK -> press a key within 10 seconds -> *Enroll key
from disk* -> choose the volume -> `derpos.cer` -> *Continue* -> *Yes* -> *Reboot*.
Check the certificate you are enrolling. Later builds signed with the same key need no
further enrollment.

Things to consider:
- The firmware must trust the CA that signed this shim. Some PCs, notably "Secured-core"
  ones, ship with the third-party CA disabled ([Lenovo example][lenovo]). Enabling it
  changes db, so suspend BitLocker first.
- MOK is stored in the PC's NVRAM and remains until removed. Any shim-based system on that
  PC will then accept binaries signed with your key.
- shim may update its revocation level (`SbatLevel`) in NVRAM. This can stop old shim or
  GRUB installations on the same PC from starting. (From general knowledge of shim; not
  verified for this version.)
- MOK enrollment does not change PK, KEK or db, so it should not affect the BitLocker
  measurements of Windows' own boot path. This is reasoning, not tested.
- Firmware that insists on `NX_COMPAT` could refuse this shim. Not verified.

### Option B: add your certificate to the firmware's db
Many firmware setups can *append* a certificate or file hash to db. Then no shim is
needed: put the signed DerpOS at `EFI\BOOT\BOOTX64.EFI`. Menus and accepted file formats
differ between vendors (not verified for any particular PC).

- **Append only.** Do not delete or replace the existing entries.
- Changing db changes PCR 7. Suspend BitLocker first
  (`Suspend-BitLocker -MountPoint C: -RebootCount 0`), make the change, start Windows once,
  then `Resume-BitLocker -MountPoint C:`. Microsoft's [BitLocker FAQ][blfaq] says manual
  db updates without suspending lead to recovery mode when BitLocker uses PCR 7. With
  `-RebootCount 0` protection stays off until you resume it.

### Option C: replace PK, KEK and db with your own (not recommended)
This gives full control and the highest risk.

- Graphics cards, network and storage adapters carry option ROMs, usually signed by
  Microsoft's third-party CAs. Without those CAs the firmware refuses them: possibly no
  picture (and DerpOS needs the GOP framebuffer), no way into setup, or a machine that no
  longer starts. The [sbctl manual][sbctl] warns that this can brick devices.
- Without Microsoft's Windows CAs in db Windows will not boot. Without Microsoft's KEK,
  Windows Update can no longer update db and dbx.
- If you do it anyway, keep all Microsoft certificates (2011 and 2023) next to your own;
  the current set is in [microsoft/secureboot_objects][objects].
- BitLocker will ask for recovery unless suspended. Firmware updates or "restore factory
  keys" remove your keys again.

### Option D: get DerpOS or an own shim signed by Microsoft (not realistic now)
According to the [UEFI signing requirements][req] (version 9.0, effective 20 October 2025):
only production quality, publicly available code; an own shim first has to pass the
[shim review][review], use shim 15.8 or newer and protect its key in a hardware module;
an independent security audit at least every 12 months; a signed SPDX SBOM in an `.sbom`
section (DerpOS has none); NX compatibility; no GPLv3. An EV certificate is recommended.
A hobby kernel that can write to any disk is unlikely to be accepted (a judgement, not a
quoted rule).

## The 2023 certificate transition
From Microsoft's [expiry notice][expiry] and [guidance for Linux distributions][linux]:

| 2011 certificate | Expired / expires | Successor |
|---|---|---|
| Corporation KEK CA 2011 | 24 June 2026 | KEK 2K CA 2023 |
| Corporation UEFI CA 2011 | 27 June 2026 | UEFI CA 2023; Option ROM UEFI CA 2023 |
| Windows Production PCA 2011 | 19 October 2026 | Windows UEFI CA 2023 |

- Existing signed boot loaders keep working while the 2011 CA stays in db and they are not
  revoked. (QEMU's firmware also booted the Debian shim with only the expired 2011 CA.)
- Since 26 June 2026 Microsoft signs new third-party binaries with the 2023 CAs only.
- A PC trusting only the 2011 CA will not start a shim signed only with 2023, and the
  reverse. The dual-signed Debian shim above covers both today; a future one may not.
- Check a PC in an administrator PowerShell (read-only; not run for this document):
  `[Text.Encoding]::ASCII.GetString((Get-SecureBootUEFI db).bytes) -match 'Microsoft Corporation UEFI CA 2011|Microsoft UEFI CA 2023'`

  `False` means the third-party CA is absent (the Secured-core case above).

## Limits
- Secure Boot only checks what the firmware (or shim) starts. DerpOS does not measure
  anything into the TPM, does not consult db/dbx/MOK itself, and gives whoever sits at the
  shell full disk access.
- Every build signed with a trusted key stays trusted. SBAT revocation only applies when
  starting through shim, and only if a revocation policy names `derpos`. Without shim,
  revoke by dbx entry or by removing the certificate.

[mitig]: https://learn.microsoft.com/en-us/windows-hardware/drivers/bringup/uefi-ca-memory-mitigation-requirements
[req]: https://techcommunity.microsoft.com/blog/hardware-dev-center/updated-microsoft-uefi-signing-requirements/1062916
[expiry]: https://support.microsoft.com/en-us/servicing/os/secure-boot/2025/06/windows-secure-boot-certificate-expiration-and-ca-updates
[linux]: https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/linux-distribution-guidance-handling-2023keys
[blfaq]: https://learn.microsoft.com/en-us/windows/security/operating-system-security/data-protection/bitlocker/faq
[sbctl]: https://man.archlinux.org/man/extra/sbctl/sbctl.8.en
[objects]: https://github.com/microsoft/secureboot_objects
[review]: https://github.com/rhboot/shim-review
[lenovo]: https://download.lenovo.com/pccbbs/mobiles_pdf/Enable_Secure_Boot_for_Linux_Secured-core_PCs.pdf
