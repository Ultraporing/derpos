# Reads "NAME 0xVALUE" lines (the #defines near a driver), then the C files of one folder; prints "strong" when a
# PCI device table in them has an entry with the vendor and the device (variables vendor, device: lower case hex
# without 0x), "weak" when it has the device and names no vendor. Macros are resolved, PCI_VDEVICE(NAME, x) too.
NR == FNR { map[$1] = tolower($2); next }
/MODULE_DEVICE_TABLE\(pci/ { next }
/\[\][^=]*=[ \t]*\{/ { table = 1; next }
/^\};/ { table = 0; next }
table {
    s = $0
    while (match(s, /PCI_VDEVICE\([A-Za-z0-9_]+/)) {
        n = substr(s, RSTART + 13, RLENGTH - 13)
        v = ("PCI_VENDOR_ID_" n) in map ? map["PCI_VENDOR_ID_" n] : "0x0"
        s = substr(s, 1, RSTART - 1) "PCI_DEVICE(" v substr(s, RSTART + RLENGTH)
    }
    out = ""
    while (match(s, /[A-Za-z_][A-Za-z_0-9]*/)) {
        tok = substr(s, RSTART, RLENGTH)
        out = out substr(s, 1, RSTART - 1) ((tok in map) ? map[tok] : tok)
        s = substr(s, RSTART + RLENGTH)
    }
    out = tolower(out s) " "
    if (out !~ ("0x0*" device "[^0-9a-f]")) next
    if (out ~ ("0x0*" vendor "[^0-9a-f]")) { print "strong"; exit }
    rest = out
    gsub("0x0*" device "[^0-9a-f]", " ", rest)
    if (rest !~ /0x[0-9a-f][0-9a-f][0-9a-f][0-9a-f]/ && rest !~ /vendor/) weak = 1
}
END { if (weak) print "weak" }
