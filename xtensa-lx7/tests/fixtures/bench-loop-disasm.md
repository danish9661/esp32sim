# Bench-loop disassembly behind the fused counter path (fix/jit-perf)

Toolchain: `xtensa-esp32s3-elf-gcc 14.2.0 (crosstool-NG esp-14.2.0_20260121)`,
objdump 2.43.1 — the ESP-IDF v5.5.4 xtensa-esp toolchain family.
Compile: `xtensa-esp32s3-elf-gcc -Os -mlongcalls -ffreestanding -nostdlib -c bench.c`
(bare shapes) and `arduino-cli compile --fqbn esp32:esp32:esp32s3` (Arduino-ESP32
3.3.10 sketches, ELF `*.ino.elf`, `_Z4loopv`). Sketches:

- Empty volatile loop: `for (volatile int i = 0; i < 4000; i++) {}`
- Frontend compute bench (`OpenHW-studio-frontend/tests/e2e/esp32-speed.spec.js`):
  `for (unsigned long i = 0; i < 200000UL; i++) total = total + 1;` with
  `volatile unsigned long total` in `.bss` (0x3fc96788 in the Arduino ELF).

## Empty volatile loop (bare -Os, `bench_empty`), loop body at 0x14

```
   0:  006136         entry   a1, 48
   3:  080c           movi.n  a8, 0
   5:  9fa092         movi    a9, 159
   8:  0020c0         memw
   b:  0189           s32i.n  a8, a1, 0
   d:  0fd992         addmi   a9, a9, 0xf00
  10:  000306         j       20
  14:  0020c0         memw            ; body
  17:  0188           l32i.n  a8, a1, 0
  19:  881b           addi.n  a8, a8, 1
  1b:  0020c0         memw
  1e:  0189           s32i.n  a8, a1, 0
  20:  0020c0         memw            ; condition
  23:  0188           l32i.n  a8, a1, 0
  25:  eba987         bge     a9, a8, 14
```

One block from the body (`memw; l32i; addi 1; memw; s32i; memw; l32i; bge` back to
the body head) — the fused one-block branch shape. Bound register a9 = 4000
(159 + 0xf00), counter is the stack slot at a1+0, reloaded/stored every iteration;
the condition reloads it too.

## Empty volatile loop (Arduino ELF `_Z4loopv` at 0x42001a6c), two-block form

```
42001a6c: 006136         entry   a1, 48
42001a6f: 0cc182         addi    a8, a1, 12
42001a72: 090c           movi.n  a9, 0
42001a74: 9fa0a2         movi    a10, 159
42001a77: 0020c0         memw
42001a7a: 0899           s32i.n  a9, a8, 0
42001a7c: 0fdaa2         addmi   a10, a10, 0xf00
42001a7f: 0020c0         memw            ; cond block
42001a82: 0898           l32i.n  a9, a8, 0
42001a84: 2caa97         bge     a10, a9, 42001ab4
...
42001ab4: 0020c0         memw            ; body block
42001ab7: 0898           l32i.n  a9, a8, 0
42001ab9: 991b           addi.n  a9, a9, 1
42001abb: 0020c0         memw
42001abe: 0899           s32i.n  a9, a8, 0
42001ac0: ffeec6         j       42001a7f
```

Body block ends with `j cond`; condition block is `memw; l32i; bge` — the fused
two-block branch shape. Pointer register a8 = a1+12 is loop-invariant.

## Frontend compute bench (Arduino ELF `_Z4loopv` at 0x42001a98), hardware LOOP

```
42001a98: 004136         entry   a1, 32
42001a9b: f96761         l32r    a6, 42000038 <total>      ; &total 0x3fc96788
42001a9e: f96581         l32r    a8, 42000034              ; 0x30d40 = 200000
42001aa1: 0e8876         loop    a8, 42001ab3
42001aa4: 0020c0         memw            ; body (LBEG..LEND)
42001aa7: 002692         l32i    a9, a6, 0
42001aaa: 01c992         addi    a9, a9, 1
42001aad: 0020c0         memw
42001ab0: 006692         s32i    a9, a6, 0
42001ab3: f95c71         l32r    a7, ...(Serial0)          ; LEND
```

Hardware-loop body `memw; l32i; addi 1; memw; s32i` — the fused hardware-loop
shape (EX197's store-run sibling: load+add+store of one cell instead of stores
of an invariant register over a stride).

## Register-only counter (bare -Os, `bench_reg`, for reference)

```
  50: 004136         entry   a1, 32
  53: 029d           mov.n   a9, a2
  55: 080c           movi.n  a8, 0
  57: 020c           movi.n  a2, 0
  59: 0000c6         j       60
  5c: 228a           add.n   a2, a2, a8
  5e: 881b           addi.n  a8, a8, 1
  60: f89897         bne     a8, a9, 5c
  63: f01d           retw.n
```

Register-only loops already run as tight compiled blocks; the fused path covers
the RAM-backed volatile forms above (the shapes the benchmark sketches actually
emit, where every iteration pays two memory accesses and a `memw` pair).
