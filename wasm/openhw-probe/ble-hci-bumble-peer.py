#!/usr/bin/env python3
"""Bumble controller + GATT client for the esp32sim HCI-forwarding proof.

Speaks Bumble's `ws-server` H4 transport: one H4 packet per binary WebSocket
frame, the same framing the worker's `ble-hci-relay` op sends. This is a real
Bumble stack (0.0.231), not a hand-written responder. Events are printed as
JSON lines on stdout so the Node harness can assert them.
"""
import asyncio
import json
import logging
import sys

logging.basicConfig(level=logging.WARNING, stream=sys.stderr)

from bumble import hci
from bumble.controller import Controller
from bumble.device import Device, Peer
from bumble.host import Host
from bumble.link import LocalLink
from bumble.transport import open_transport

PORT = int(sys.argv[1])


def emit(event, **fields):
    print(json.dumps({'event': event, **fields}), flush=True)


def patch_controller():
    """Ack the privacy/RSSI commands IDF's NimBLE sends that Bumble leaves unanswered."""
    def ack_ok(self, command):
        params = hci.HCI_GenericReturnParameters(data=bytes([0]))
        if isinstance(command, hci.HCI_SyncCommand):
            return params
        self.send_hci_packet(hci.HCI_Command_Complete_Event(
            num_hci_command_packets=1, command_opcode=command.op_code,
            return_parameters=params))
        return None

    for name in ('on_hci_le_set_privacy_mode_command', 'on_hci_le_clear_resolving_list_command',
                 'on_hci_le_add_device_to_resolving_list_command',
                 'on_hci_le_remove_device_from_resolving_list_command'):
        if not hasattr(Controller, name):
            setattr(Controller, name, ack_ok)

    def read_rssi(self, command):
        handle = getattr(command, 'connection_handle', None)
        if handle is None:
            handle = int.from_bytes(command.parameters[:2], 'little')
        data = bytes([0]) + handle.to_bytes(2, 'little') + (-60 & 0xFF).to_bytes(1, 'little')
        generic = getattr(hci, 'HCI_GenericReturnParameters', None)
        params = generic(data=data) if generic else data
        sync = getattr(hci, 'HCI_SyncCommand', None)
        if sync and isinstance(command, sync):
            return params
        self.send_hci_packet(hci.HCI_Command_Complete_Event(
            num_hci_command_packets=1, command_opcode=command.op_code,
            return_parameters=params))
        return None

    if not hasattr(Controller, 'on_hci_read_rssi_command'):
        Controller.on_hci_read_rssi_command = read_rssi


class VendorCommandShim:
    """Ack Espressif vendor commands that Bumble's HCI parser does not know.

    The esp-idf host sends `0xfc01` etc. at start-up. Bumble has no definition for
    those opcodes and its parser drops the connection on them. This is the same
    kind of small compatibility shim bumble_test.py uses for privacy commands;
    all standard HCI commands still go through Bumble's real controller.
    """

    def __init__(self, source, sink):
        self.source = source
        self.sink = sink
        self.target = None

    def set_packet_sink(self, target):
        self.target = target
        self.source.set_packet_sink(self)

    def on_packet(self, packet):
        if len(packet) >= 4 and packet[0] == 1:
            op = packet[1] | (packet[2] << 8)
            if op & 0xFC00 == 0xFC00:  # vendor-specific command
                self.target.send_hci_packet(hci.HCI_Command_Complete_Event(
                    num_hci_command_packets=1, command_opcode=op,
                    return_parameters=hci.HCI_GenericReturnParameters(data=bytes([0]))))
                emit('vendor-acked', opcode=f'0x{op:04x}')
                return
        self.target.on_packet(packet)


async def main():
    patch_controller()
    transport = await open_transport(f'ws-server:127.0.0.1:{PORT}')
    shim = VendorCommandShim(transport.source, transport.sink)
    link = LocalLink()
    controller = Controller('emu-controller', host_source=shim,
                            host_sink=transport.sink, link=link,
                            public_address='00:11:22:33:44:55')
    controller.random_address = hci.Address('00:11:22:33:44:55', hci.Address.PUBLIC_DEVICE_ADDRESS)

    # Match the controller capabilities the firmware already accepts in the
    # minimal-responder proof. Bumble's defaults (HCI 9.0, 27-byte ACL buffers,
    # a different supported-command mask) make this IDF host restart during
    # start-up; only these information responses are shimmed, all link-layer
    # and GATT work stays in Bumble.
    def fixed(event_name, params):
        def handler(self, _command):
            self.send_hci_packet(hci.HCI_Command_Complete_Event(
                num_hci_command_packets=1, command_opcode=command_opcode[event_name],
                return_parameters=hci.HCI_GenericReturnParameters(data=bytes(params))))
            return None
        setattr(controller, event_name, handler.__get__(controller, Controller))

    command_opcode = {
        'on_hci_read_local_version_information_command': 0x1001,
        'on_hci_read_local_supported_commands_command': 0x1002,
        'on_hci_read_local_features_command': 0x1003,
        'on_hci_le_read_buffer_size_command': 0x2002,
        'on_hci_le_read_local_supported_features_command': 0x2003,
    }
    commands = bytearray(65)
    for octet, bits in [(0, 0x20), (2, 0x80), (5, 0xd0), (7, 0xab), (10, 0xf0), (14, 0xf8),
                        (15, 0x22), (18, 8), (22, 4), (25, 0xf7), (26, 0xff), (27, 0xff),
                        (28, 8), (34, 0xf8), (35, 0x07), (39, 0x04)]:
        commands[octet + 1] = bits
    fixed('on_hci_read_local_version_information_command', [0, 8, 0, 0, 8, 0xff, 0xff, 0, 0])
    fixed('on_hci_read_local_supported_commands_command', commands)
    fixed('on_hci_read_local_features_command', [0, 0, 0, 0, 0, 0x40, 0, 0, 0x80])
    fixed('on_hci_le_read_buffer_size_command', [0, 0xfb, 0, 8])
    fixed('on_hci_le_read_local_supported_features_command', [0, 0x40, 0, 0, 0, 0, 0, 0, 0])
    phone_controller = Controller('phone-controller', link=link, public_address='AA:BB:CC:DD:EE:FF')
    host = Host()
    host.controller = phone_controller
    phone_controller.host = host
    phone = Device(name='Test Phone', host=host)
    await phone.power_on()
    emit('ready', port=PORT, bumble='0.0.231')

    found = []

    def on_advertisement(advertisement):
        addr = str(advertisement.address)
        if addr in [str(d.address) for d in found]:
            return
        found.append(advertisement)
        name = advertisement.data.get(0x09, b'')
        if isinstance(name, bytes):
            name = name.decode('utf-8', errors='replace')
        emit('advertisement', address=addr, name=str(name))

    phone.on('advertisement', on_advertisement)
    await phone.start_scanning()
    for _ in range(40):
        await asyncio.sleep(0.25)
        if found:
            break
    await phone.stop_scanning()
    if not found:
        emit('failed', reason='no advertisement from guest')
        return

    target = found[0]
    try:
        connection = await phone.connect(target.address, timeout=10)
        emit('connected', address=str(target.address))
        peer = Peer(connection)
        await peer.discover_services()
        for service in peer.services:
            await service.discover_characteristics()
            for char in service.characteristics:
                if char.properties & 0x02:   # readable
                    value = await char.read_value()
                    emit('read', uuid=str(char.uuid), value=value.hex())
                if char.properties & 0x08:   # writable
                    await char.write_value(bytes([0x4f, 0x48, 0x57]))  # 'OHW'
                    emit('write', uuid=str(char.uuid), value='4f4857')
                if char.properties & 0x02:   # read back after write
                    value = await char.read_value()
                    emit('read-back', uuid=str(char.uuid), value=value.hex())
        emit('gatt-complete', services=len(peer.services))
        await connection.disconnect()
        emit('disconnected')
    except Exception as error:
        emit('failed', reason=f'{type(error).__name__}: {error}')
    await asyncio.sleep(0.2)
    await transport.close()


if __name__ == '__main__':
    asyncio.run(main())
