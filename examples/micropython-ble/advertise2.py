# MicroPython guest BLE peripheral holding TWO simultaneous central connections:
# it re-advertises on every central connect (and disconnect), so the host's virtual
# peer can bring a second link up while the first stays up. Run as main.py from
# build-vfs.sh; driven by wasm/openhw-probe/micropython-ble-two-link-proof.mjs,
# which connects twice, writes on link 1, disconnects link 1, reads on link 2 and
# disconnects it, checking the MPY2-* markers below.
import bluetooth
import time
from micropython import const

_IRQ_CENTRAL_CONNECT = const(1)
_IRQ_CENTRAL_DISCONNECT = const(2)
_IRQ_GATTS_WRITE = const(3)
_FLAG_READ = const(0x02)
_FLAG_WRITE = const(0x08)

SERVICE_UUID = bluetooth.UUID('beb5483e-36e1-4688-b7f5-ea07361b26a8')
CHAR_UUID = bluetooth.UUID('beb5483e-36e1-4688-b7f5-ea07361b26a9')

print('MPY2-BOOT')
ble = bluetooth.BLE()
conns = []


def advertise():
    ble.gap_advertise(100000, adv_data=b'\x02\x01\x06\x09\x09MPY-Peer')


def irq(event, data):
    if event == _IRQ_CENTRAL_CONNECT:
        conns.append(data[0])
        print('MPY2-CONNECTED', data[0])
        advertise()
    elif event == _IRQ_CENTRAL_DISCONNECT:
        if data[0] in conns:
            conns.remove(data[0])
        print('MPY2-DISCONNECTED', data[0])
        advertise()
    elif event == _IRQ_GATTS_WRITE:
        print('MPY2-GATTS-WRITE', bytes(ble.gatts_read(data[1])).hex())
    else:
        print('MPY2-IRQ-OTHER', event, tuple(data))


try:
    print('MPY2-ACTIVE', ble.active(True))
    ble.irq(irq)
    (handles,) = ble.gatts_register_services(((SERVICE_UUID, ((CHAR_UUID, _FLAG_READ | _FLAG_WRITE),)),))
    value_handle = handles[0]
    ble.gatts_write(value_handle, b'Hello World says Neil')
    advertise()
    print('MPY2-ADVERTISING', value_handle)
    for _ in range(120):
        time.sleep_ms(250)
    print('MPY2-FINAL', tuple(conns))
except Exception as e:
    print('MPY2-ERROR', str(e))
