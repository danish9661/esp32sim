# MicroPython guest BLE peripheral: run as main.py from build-vfs.sh.
# Host truth is a real Bumble 0.0.231 central on the forwarded H4 pipe; this
# script registers a readable/writable GATT characteristic and advertises.
import bluetooth
import time
from micropython import const

# The firmware omits constants from the module; define the ones used here.
_IRQ_CENTRAL_CONNECT = const(1)
_IRQ_CENTRAL_DISCONNECT = const(2)
_IRQ_GATTS_WRITE = const(3)
_FLAG_READ = const(0x02)
_FLAG_WRITE = const(0x08)

SERVICE_UUID = bluetooth.UUID('beb5483e-36e1-4688-b7f5-ea07361b26a8')
CHAR_UUID = bluetooth.UUID('beb5483e-36e1-4688-b7f5-ea07361b26a9')

print('MPY-BLE-BOOT')
print('MPY-BLE-VERSION', __import__('sys').version)
ble = bluetooth.BLE()
state = {'conn': None, 'write': None}


def irq(event, data):
    if event == _IRQ_CENTRAL_CONNECT:
        state['conn'] = data[0]
        print('MPY-CONNECTED', data[0])
    elif event == _IRQ_CENTRAL_DISCONNECT:
        print('MPY-DISCONNECTED', data[0])
    elif event == _IRQ_GATTS_WRITE:
        value = bytes(ble.gatts_read(data[1]))
        state['write'] = value
        print('MPY-GATTS-WRITE', value.hex())
    else:
        print('MPY-IRQ-OTHER', event, tuple(data))


try:
    print('MPY-BLE-ACTIVE', ble.active(True))
    ble.irq(irq)
    # Advertising must be stopped before registering services; it is off at boot.
    (handles,) = ble.gatts_register_services(((SERVICE_UUID, ((CHAR_UUID, _FLAG_READ | _FLAG_WRITE),)),))
    value_handle = handles[0]
    ble.gatts_write(value_handle, b'Hello World says Neil')
    ble.gap_advertise(100000, adv_data=b'\x02\x01\x06\x09\x09MPY-Peer')
    print('MPY-ADVERTISING', value_handle)
    for _ in range(80):
        time.sleep_ms(250)
    print('MPY-FINAL', state['conn'], state['write'])
except Exception as e:
    print('MPY-BLE-ERROR', str(e))
