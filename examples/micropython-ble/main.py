# Guest proof script for the esp32sim MicroPython BLE harness.
# Runs as main.py from a LittleFS image in the vfs partition of the official
# ESP32_GENERIC_C3 v1.29.0 firmware. All output is guest truth over UART0.
import bluetooth

print("MPY-BLE-BOOT")
print("MPY-BLE-VERSION", __import__("sys").version)
ble = bluetooth.BLE()
print("MPY-BLE-OBJ", str(ble))
try:
    print("MPY-BLE-ACTIVE-BEFORE", ble.active())
    print("MPY-BLE-ACTIVE-SET", ble.active(True))
    print("MPY-BLE-ACTIVE-AFTER", ble.active())
    print("MPY-BLE-MAC", ble.config("mac"))
except Exception as e:
    print("MPY-BLE-ERROR", str(e))
print("MPY-BLE-DONE")
