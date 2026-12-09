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
import os
import sys

_log_level = logging.DEBUG if os.environ.get('BUMBLE_DEBUG') else logging.WARNING
_log_stream = sys.stderr
if os.environ.get('BUMBLE_LOG_FILE'):
    _log_stream = open(os.environ['BUMBLE_LOG_FILE'], 'w', buffering=1)
logging.basicConfig(level=_log_level, stream=_log_stream)

from bumble import hci
from bumble.controller import Controller
from bumble.device import Device, Peer
from bumble.host import Host
from bumble.link import LocalLink
from bumble.pairing import PairingConfig, PairingDelegate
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
        self.pending_encryption = None
        self.original_send = None

    def set_packet_sink(self, target):
        self.target = target
        self.source.set_packet_sink(self)

    def on_packet(self, packet):
        if len(packet) >= 4 and packet[0] == 1:
            op = packet[1] | (packet[2] << 8)
            if op & 0xFC00 == 0xFC00:  # vendor-specific command
                # Bluedroid expects its adv-report-flow-control vendor commands to
                # succeed; NimBLE's 0xfc01 probe must report Unknown Command.
                status = 0 if op in (0xFD09, 0xFD0A, 0xFD0C, 0xFD12, 0xFD16) else 1
                self.target.send_hci_packet(hci.HCI_Command_Complete_Event(
                    num_hci_command_packets=1, command_opcode=op,
                    return_parameters=hci.HCI_GenericReturnParameters(data=bytes([status]))))
                emit('vendor-acked', opcode=f'0x{op:04x}')
                return
            if op in (0x201A, 0x201B):
                # LE LTK Request Reply / Negative Reply: Bumble's Controller has
                # no handler, but NimBLE sends one when we ask it for the LTK.
                # NimBLE's ble_hci_le_lt_key_req_reply_rp is a 2-byte
                # connection handle, NOT status-only. A 1-byte ack makes
                # ble_hs_hci_process_ack log "Received status 0" and reset.
                handle = packet[4] | (packet[5] << 8)
                self.target.send_hci_packet(hci.HCI_Command_Complete_Event(
                    num_hci_command_packets=1, command_opcode=op,
                    return_parameters=hci.HCI_GenericReturnParameters(
                        data=bytes([0, handle & 255, handle >> 8]))))
                emit('ltk-reply-acked', opcode=f'0x{op:04x}', handle=handle)
                if self.pending_encryption is not None and self.original_send:
                    self.original_send(self.pending_encryption)
                    self.pending_encryption = None
                    emit('deferred-encryption-change')
                return
            if op in (0x2022, 0x2020, 0x2023):
                # LE Set Data Length / Read Suggested Data Length / Read Max Data
                # Length: Bumble's controller has no handler; NimBLE expects success.
                self.target.send_hci_packet(hci.HCI_Command_Complete_Event(
                    num_hci_command_packets=1, command_opcode=op,
                    return_parameters=hci.HCI_GenericReturnParameters(data=bytes([0]))))
                emit('data-length-acked', opcode=f'0x{op:04x}')
                return
            if op == 0x041D:
                # Read Remote Version Information is a BR/EDR command Bumble has
                # no handler for. NimBLE sends it after an LE link is up and waits
                # for the ack; without it the host resets 2 s later. Mirror the
                # built-in controller: Command Status followed by event 0x0c.
                handle = packet[4] | (packet[5] << 8)
                # NimBLE treats a Command Status for this command as a malformed
                # ack and resets; answer with Command Complete instead.
                self.target.send_hci_packet(hci.HCI_Command_Complete_Event(
                    num_hci_command_packets=1, command_opcode=op,
                    return_parameters=hci.HCI_GenericReturnParameters(
                        data=bytes([0, handle & 255, handle >> 8, 8, 0xFF, 0xFF, 0, 0]))))
                emit('remote-version-acked', handle=handle)
                return
            if op == 0x2016:
                handle = packet[4] | (packet[5] << 8)
                self.target.send_hci_packet(hci.HCI_Command_Complete_Event(
                    num_hci_command_packets=1, command_opcode=op,
                    return_parameters=hci.HCI_GenericReturnParameters(data=bytes([0]))))
                self.target.send_hci_packet(hci.HCI_LE_Read_Remote_Features_Complete_Event(
                    status=hci.HCI_ErrorCode.SUCCESS, connection_handle=handle,
                    le_features=bytes.fromhex('ff49010000000000')))
                emit('remote-features-acked', handle=handle)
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
        'on_hci_read_buffer_size_command': 0x1005,
        'on_hci_read_local_name_command': 0x0C14,
        'on_hci_write_default_erroneous_data_reporting_command': 0x0C5B,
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
    fixed('on_hci_read_buffer_size_command', [0, 0xfb, 0, 0, 8, 0, 0, 0])
    fixed('on_hci_read_local_name_command', [0] + [0] * 248)
    fixed('on_hci_write_default_erroneous_data_reporting_command', [0])
    fixed('on_hci_le_read_buffer_size_command', [0, 0xfb, 0, 8])
    fixed('on_hci_le_read_local_supported_features_command', [0, 0x41, 0, 0, 0, 0, 0, 0, 0])

    # Read Local Extended Features (0x1004) is page-dependent, so it cannot use
    # fixed(): report the ESP32 controller's pages (max page 1; page > 1 is an
    # Invalid HCI Command Parameters error, as esp-soc's built-in controller
    # answers). Bumble's native reply claims max page 3 with an all-zero page 2
    # and different page-0 feature bits; classic Bluedroid rejects that
    # capability set during init and reset-loops its HCI bring-up instead of
    # ever enabling advertising. The other fixed() responses above already
    # match the built-in controller's values for the same reason.
    def read_extended_features(self, command):
        page = getattr(command, 'page_number', 0)
        if page == 0:
            params = [0, 0, 1, 0, 0, 0, 0, 0x40, 0, 0, 0x80]
        elif page == 1:
            params = [0, 1, 1, 2, 0, 0, 0, 0, 0, 0, 0]
        else:
            params = [0x12]
        self.send_hci_packet(hci.HCI_Command_Complete_Event(
            num_hci_command_packets=1, command_opcode=0x1004,
            return_parameters=hci.HCI_GenericReturnParameters(data=bytes(params))))
        return None
    controller.on_hci_read_local_extended_features_command = read_extended_features.__get__(controller, Controller)

    # Keep the controller's link-layer address at the public address the phone
    # connected to. If we let the guest's LE Set Random Address change it,
    # Bumble's LocalLink cannot find the connection for subsequent ACL traffic
    # and logs "no connection for <random address>".
    def keep_public_address(self, _command):
        return hci.HCI_StatusReturnParameters(hci.HCI_ErrorCode.SUCCESS)
    controller.on_hci_le_set_random_address_command = keep_public_address.__get__(controller, Controller)

    # A real peripheral controller asks its host for the LTK when the peer starts
    # encryption. Bumble's LocalLink controller skips that and goes straight to
    # Encryption Change, which makes NimBLE abort pairing with reason 0x08.
    # Inject LE Long Term Key Request before the first Encryption Change.
    # LTK-request injection is disabled: with zero key distribution negotiated,
    # Bumble completes SC pairing without it, and injecting it makes NimBLE reset.
    # Real peripheral order: ask the host for the LTK and hold Encryption
    # Change until the guest has supplied it.
    shim.original_send = controller.send_hci_packet

    def send_with_ltk_request(packet):
        if shim.pending_encryption is None and bytes(packet)[:2] == b'\x04\x08':
            shim.pending_encryption = packet
            shim.original_send(hci.HCI_LE_Long_Term_Key_Request_Event(
                connection_handle=1, random_number=bytes(8), encryption_diversifier=0))
            emit('ltk-request-sent')
            return
        return shim.original_send(packet)
    controller.send_hci_packet = send_with_ltk_request
    phone_controller = Controller('phone-controller', link=link, public_address='AA:BB:CC:DD:EE:FF')
    host = Host()
    host.controller = phone_controller
    phone_controller.host = host
    phone = Device(name='Test Phone', host=host)
    # SC JustWorks without bonding: no identity/enc key distribution is
    # negotiated, so neither side waits for key material after encryption.
    phone.pairing_config_factory = lambda connection: PairingConfig(
        sc=True, mitm=False, bonding=False,
        delegate=PairingDelegate(
            local_initiator_key_distribution=0,
            local_responder_key_distribution=0),
        identity_address_type=PairingConfig.AddressType.PUBLIC)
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
    # Up to 60 s for the first advertisement: the S3 MicroPython guest takes
    # tens of seconds of wall time to boot and advertise under the JIT, and a
    # 10 s window made that proof fail before the guest emitted anything.
    for _ in range(240):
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
        try:
            emit('pairing-start')
            await asyncio.wait_for(phone.pair(connection), timeout=15)
            emit('pairing-complete', encrypted=bool(getattr(connection, 'encrypted', False)),
                 encryption=str(getattr(connection, 'encryption', None)))
        except Exception as error:
            emit('pairing-failed', reason=f'{type(error).__name__}: {error}',
                 encryption=str(getattr(connection, 'encryption', None)))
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
