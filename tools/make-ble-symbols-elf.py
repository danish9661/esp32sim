#!/usr/bin/env python3
"""Extract the VHCI hook symbols from an application ELF into a tiny ELF32.

esp32sim's `esp32sim_ble_virtual` only uses the ELF symbol table (see
esp-soc/src/elf.rs), not its code or debug sections. A browser runner that has
a firmware image but a large ELF can therefore ship this ~1 KiB symbol-only
ELF alongside the image and still install the virtual BLE controller.

  tools/make-ble-symbols-elf.py INPUT.elf OUTPUT.elf

The extracted addresses are the ones the matching firmware calls; a symbol ELF
from a different build would install hooks at the wrong addresses and is not
supported. MIT, like this repository.
"""
import struct
import sys

NEEDED = [
    'esp_bt_controller_init', 'esp_bt_controller_enable',
    'esp_vhci_host_register_callback', 'esp_vhci_host_check_send_available',
    'esp_vhci_host_send_packet', 'xTaskCreatePinnedToCore', 'vTaskDelay',
    '_bt_controller_bss_start', '_bt_controller_bss_end',
]


def u16(d, o):
    return struct.unpack_from('<H', d, o)[0]


def u32(d, o):
    return struct.unpack_from('<I', d, o)[0]


def sections(d):
    shoff, shentsize, shnum, shstrndx = u32(d, 32), u16(d, 46), u16(d, 48), u16(d, 50)
    return [d[shoff + i * shentsize: shoff + (i + 1) * shentsize] for i in range(shnum)], shstrndx


def data(d, s):
    return d[u32(s, 16): u32(s, 16) + u32(s, 20)]


def build(src, dst):
    d = open(src, 'rb').read()
    assert d[:4] == b'\x7fELF' and d[4] == 1 and d[5] == 1, 'need ELF32 LE'
    secs, shstrndx = sections(d)
    names = data(d, secs[shstrndx])
    found = {}
    for s in secs:
        if u32(s, 4) != 2:                       # SHT_SYMTAB
            continue
        entsize, strings = u32(s, 36), data(d, secs[u32(s, 24)])
        for rec in [data(d, s)[i:i + entsize] for i in range(0, len(data(d, s)), entsize)]:
            off = u32(rec, 0)
            name = strings[off:strings.find(b'\0', off)].decode()
            if name in NEEDED and name not in found:
                found[name] = (u32(rec, 4), u32(rec, 8), rec[12])
    missing = [n for n in NEEDED if n not in found]
    if missing:
        raise SystemExit(f'missing symbols: {", ".join(missing)}')

    # New .strtab / .shstrtab and a 16-byte-per-entry .symtab with just our records.
    strtab = b'\0'
    offsets = {}
    for name in NEEDED:
        offsets[name] = len(strtab)
        strtab += name.encode() + b'\0'
    shstrtab = b'\0.symtab\0.strtab\0.shstrtab\0'
    symi, stri, shstri = shstrtab.index(b'.symtab'), shstrtab.index(b'.strtab'), shstrtab.index(b'.shstrtab')
    symtab = b'\0' * 16
    for name in NEEDED:
        value, size, info = found[name]
        symtab += struct.pack('<IIIBBH', offsets[name], value, size, info, 0, 1)
    body = symtab + strtab + shstrtab
    sym_off = 52
    str_off = sym_off + len(symtab)
    shstr_off = str_off + len(strtab)
    shoff = (shstr_off + len(shstrtab) + 3) & ~3
    hdr = bytearray(52)
    hdr[:16] = b'\x7fELF\x01\x01\x01' + b'\0' * 9
    struct.pack_into('<HHIIIIIHHHHHH', hdr, 16,
                     2, 243, 1, u32(d, 24), 0, shoff, u32(d, 36),
                     52, 0, 0, 40, 4, 3)
    def sh(name, typ, off, size, link=0, entsize=0):
        return struct.pack('<IIIIIIIIII', name, typ, 0, 0, off, size, link, 0, 4, entsize)
    shdrs = (b'\0' * 40 + sh(symi, 2, sym_off, len(symtab), 2, 16)
             + sh(stri, 3, str_off, len(strtab)) + sh(shstri, 3, shstr_off, len(shstrtab)))
    open(dst, 'wb').write(hdr + body + b'\0' * (shoff - len(hdr) - len(body)) + shdrs)
    print(f'{dst}: {shoff + len(shdrs)} bytes, {len(NEEDED)} symbols')


if __name__ == '__main__':
    build(sys.argv[1], sys.argv[2])
