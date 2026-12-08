#!/usr/bin/env bash
# Run the ESP-IDF OpenThread CLI firmware (examples/openthread/ot_cli, target esp32c6)
# on esp32sim-c6 natively, script the OT console over UART0, and capture the console
# plus the --debug ieee802154 radio narration. See README.md in this directory.
#
# Usage:
#   examples/thread-ot/run-ot-cli.sh [FW_DIR] [MAX_SECONDS] [OUT_LOG]
#
#   FW_DIR        idf.py build directory holding bootloader/bootloader.bin,
#                 partition_table/partition-table.bin, esp_ot_cli.bin, esp_ot_cli.elf
#                 (default: $FW_DIR, else /tmp/opencode/thread-proof/ot_cli/build)
#   MAX_SECONDS   emulated run length (default 90)
#   OUT_LOG       console+radio log destination (default ot-leader.log in cwd)
#
# Environment:
#   ROM_ELF       ESP32-C6 mask ROM ELF (default: $ESP32SIM_ROM_DIR/esp32c6_rev0_rom.elf,
#                 else the copy under web/wasm/fw in the main checkout -- the worktree
#                 copy of the ROM ELFs is not tracked in git)
#   EMU           esp32sim-c6 binary (default: <repo>/target/release/esp32sim-c6)
set -u

ROOT=$(cd "$(dirname "$0")/../.." && pwd)
FW_DIR=${1:-${FW_DIR:-/tmp/opencode/thread-proof/ot_cli/build}}
MAX_SECONDS=${2:-90}
OUT_LOG=${3:-ot-leader.log}
EMU=${EMU:-$ROOT/target/release/esp32sim-c6}
ROM_ELF=${ROM_ELF:-${ESP32SIM_ROM_DIR:+$ESP32SIM_ROM_DIR/esp32c6_rev0_rom.elf}}
if [ -z "$ROM_ELF" ] || [ ! -f "$ROM_ELF" ]; then
    ROM_ELF=/home/danish1075/Documents/simulator/sperte/esp32sim/web/wasm/fw/esp32c6_rev0_rom.elf
fi

for f in "$FW_DIR/bootloader/bootloader.bin" "$FW_DIR/partition_table/partition-table.bin" \
         "$FW_DIR/esp_ot_cli.bin" "$FW_DIR/esp_ot_cli.elf" "$ROM_ELF" "$EMU"; do
    if [ ! -f "$f" ]; then echo "missing: $f" >&2; exit 2; fi
done

SCRIPT=$(mktemp /tmp/ot-leader.XXXXXX.txt)
trap 'rm -f "$SCRIPT"' EXIT
cat > "$SCRIPT" <<'EOF'
2 uart0 ot factoryreset
8 uart0 ot dataset init new
10 uart0 ot dataset commit active
12 uart0 ot ifconfig up
14 uart0 ot thread start
30 uart0 ot state
35 uart0 ot ipaddr
45 uart0 ot state
50 uart0 ot ipaddr
EOF

export ESP32SIM_ROM_DIR=${ESP32SIM_ROM_DIR:-$(dirname "$ROM_ELF")}
timeout 600 "$EMU" --boot rom --rom "$ROM_ELF" \
  --bootloader "$FW_DIR/bootloader/bootloader.bin" \
  --ptable "$FW_DIR/partition_table/partition-table.bin" \
  --app "$FW_DIR/esp_ot_cli.bin" --elf "$FW_DIR/esp_ot_cli.elf" \
  --script "$SCRIPT" \
  --max-seconds "$MAX_SECONDS" --debug ieee802154 --log-periph --console uart0 \
  > "$OUT_LOG" 2>&1
rc=$?
echo "exit=$rc log=$OUT_LOG"
grep -aE "Role .*->|ot state|leader|fd[0-9a-f]{2}:" "$OUT_LOG" | head -20
exit $rc
