// Page-side BLE peer for gap 5: a tiny controller that runs over the forwarded H4
// pipe and drives an unencrypted JustWorks-style SMP exchange plus one ATT read
// and one ATT write against the emulated GATT server. It does not model RF or
// link timing; it only produces/consumes the H4 bytes a real peer would.
import { answer, leConnectionComplete, aclCredit, aclPdu, parseAcl, opcode } from './ble-hci-controller.mjs';

export class PagePeer {
  constructor(handle = 1) {
    this.handle = handle;
    this.connected = false;
    this.pairing = null;
    this.observed = [];
    this.att = [];
    this.smp = [];
    this.pending = [];
  }
  /**
   * Feed one H4 packet from the guest, return H4 packets to push back. The
   * caller owns the ordering and timing; this class has no notion of cycles.
   */
  onGuest(packet) {
    const out = [];
    if (packet[0] === 1) {
      const op = opcode(packet);
      for (const reply of answer(packet)) {
        // Advertise controller-side encryption support so the host accepts a
        // JustWorks pairing. No actual encryption is performed (link stays open).
        if (reply[0] === 4 && reply[1] === 14 && reply[4] === 0x03 && reply[5] === 0x20) {
          reply[7] |= 0x01;
        }
        out.push(reply);
      }
      // An emulator-side "peer" connects by telling its controller a link exists.
      if (op === 0x200a && packet[4] === 1 && !this.connected) {
        this.connected = true;
        out.push(leConnectionComplete(0, this.handle));
        this.observed.push({ what: 'connection', at: 'le-set-advertising-enable' });
      }
    } else if (packet[0] === 2) {
      const acl = parseAcl(packet);
      if (!acl) return out;
      out.push(aclCredit());
      this.observed.push({ what: 'guest-acl', cid: acl.cid, pdu: acl.pdu.map((b) => b.toString(16).padStart(2, '0')).join('') });
      if (acl.cid === 4) this.att.push(acl.pdu);
      if (acl.cid === 6) {
        this.smp.push(acl.pdu);
        this.onSmpResponse(acl.pdu, out);
      }
    }
    return out;
  }
  onSmpResponse(pdu, out) {
    if (!this.pairing || !pdu.length) return;
    if (this.pairing.stage === 'request' && pdu[0] === 0x02) {
      // JustWorks: no IO capability exchange is needed beyond the pairing response.
      out.push(aclPdu([0x03, ...new Array(16).fill(0x11)], 6, this.handle));
      this.pairing.stage = 'confirm';
      this.pairing.response = pdu.slice();
    } else if (this.pairing.stage === 'confirm' && pdu[0] === 0x03) {
      out.push(aclPdu([0x04, ...new Array(16).fill(0x22)], 6, this.handle));
      this.pairing.stage = 'random';
    } else if (this.pairing.stage === 'random' && pdu[0] === 0x04) {
      this.pairing.stage = 'done';
      this.pairing.random = pdu.slice();
      // Unencrypted JustWorks-style: link stays unencrypted, so no Encryption
      // Change event is sent. The guest has completed the SMP state machine.
      this.observed.push({ what: 'pairing-complete', response: this.pairing.response?.map((b) => b.toString(16).padStart(2, '0')).join('') });
    }
  }
  /** Peer triggers: sent after the link exists. */
  startPairing() {
    this.pairing = { stage: 'request' };
    // Pairing Request: legacy JustWorks, NoInputNoOutput, no OOB, no bonding,
    // no key distribution. The link stays unencrypted.
    return [aclPdu([0x01, 0x03, 0x00, 0x00, 16, 0x00, 0x00], 6, this.handle)];
  }
  attRead(handle) { return [aclPdu([0x0a, handle & 255, handle >> 8], 4, this.handle)]; }
  attWrite(handle, value) { return [aclPdu([0x12, handle & 255, handle >> 8, ...value], 4, this.handle)]; }
}
