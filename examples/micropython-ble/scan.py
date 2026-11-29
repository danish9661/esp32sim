# MicroPython guest BLE observer: run as main.py from examples/micropython-ble/build-vfs.sh.
# Host truth is the virtual peer configured with esp32sim_ble_nearby ("OpenHW-Peer").
import bluetooth
import time
from micropython import const

# v1.29 does not export the IRQ constants on the bluetooth module to save space.
_IRQ_SCAN_RESULT = const(5)
_IRQ_SCAN_DONE = const(6)

print("MPY-BLE-BOOT")
print("MPY-BLE-VERSION", __import__("sys").version)
ble = bluetooth.BLE()
results = []
done = [False]


def irq(event, data):
    if event == _IRQ_SCAN_RESULT:
        addr_type, addr, adtype, rssi, adv_data = data
        name = bytes(adv_data)
        results.append((bytes(addr).hex(), rssi, name))
        print("MPY-SCAN-RESULT", bytes(addr).hex(), rssi, name.hex())
    elif event == _IRQ_SCAN_DONE:
        done[0] = True
        print("MPY-SCAN-DONE", len(results))


ble.irq(irq)
try:
    print("MPY-BLE-ACTIVE", ble.active(True))
except Exception as e:
    print("MPY-BLE-ERROR", "active", str(e))
try:
    ble.gap_scan(1500, 30000, 30000)
    print("MPY-SCAN-STARTED")
except Exception as e:
    print("MPY-BLE-ERROR", "scan", str(e))
for _ in range(20):
    time.sleep_ms(250)
print("MPY-SCAN-FINAL", len(results))
