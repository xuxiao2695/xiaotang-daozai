"""读取 `3151:5007` 共用 2.4G 接收器的电量。

怒喵 Infinity.100 在接口 2 使用 0 号 Feature 报告查询基座状态。
基座状态缺少有效电量时，沿用原厂驱动的中继流程读取鼠标电量。
https://github.com/TheMasterDingo/aminf-cli/blob/main/tests/fixtures/100-dongle.json
https://github.com/TheMasterDingo/aminf-cli/blob/main/aminf/m100/device.py
https://github.com/HeyOkay/HaloBattery/issues/72

AJAZZ AJ159 APEX 的同 ID 接收器沿用原上游 0x05 读法。
两个读法都只显示鼠标电量，充电状态保持未知。
"""
from __future__ import annotations

import time
from typing import List, Optional, Tuple

try:
    import hid
except ImportError:              # pragma: no cover
    hid = None

from . import hidlist
from .base import DeviceStatus, Provider, hexdump, log

VID = 0x3151
PID = 0x5007
NAME = "AM Infinity 8K Mouse"
SHARED_NAME = "3151:5007 2.4G 鼠标接收器"

CONTROL_USAGE_PAGE = 0xFFFF      # the control collection: usage page 0xFFFF ...
CONTROL_USAGE = 0x02             # ... and usage 0x02 (interface 2 / MI_02 in the reference)

STATUS_REPORT_ID = 0x05          # the vendor status report the charge rides in
STATUS_POLL_OPCODE = 0xF7        # the vendor's ~1 Hz status poll, zero payload
POLL_LENGTHS = (65, 67)          # the app sends 65; the hardware probe tries both
SETTLE_S = 0.03                  # one 2.4G round-trip is enough from cold
ASLEEP_KEEP = 300                # s, as in the other receiver providers
RELAY_OPEN = 0xF6
RELAY_LENGTH = 0xFE
RELAY_FETCH = 0xFC
MOUSE_BATTERY = 0xD6


def control_collection(ifaces: List[dict]) -> Optional[dict]:
    """The one collection the status poll may go to: usage page 0xFFFF, usage 0x02."""
    for d in ifaces:
        if d.get("usage_page") == CONTROL_USAGE_PAGE and d.get("usage") == CONTROL_USAGE:
            return d
    return None


def parse_charge(frame) -> Optional[int]:
    """Charge percent from a status report, or None when there is no usable value.

    Windows hidapi keeps the requested report id at index 0 (`05 00 00 64 ...`,
    charge at byte 3); an unnumbered Linux read has no id prefix (charge at
    byte 2). The bytes between the id and the charge are zero padding - a
    non-zero there is junk a wireless reconnect can return and is refused. A
    charge of 0 means the link is not up yet.
    """
    if not frame or len(frame) < 4:
        return None
    charge_index = 3 if frame[0] == STATUS_REPORT_ID else 2
    for i in range(1, charge_index):
        if frame[i] != 0:
            return None
    charge = frame[charge_index]
    if not 0 < charge <= 100:
        return None
    return charge


def parse_infinity_charge(frame) -> Optional[int]:
    if frame and len(frame) == 65 and bytes(frame[:3]) == b"\0\0\0" and 0 < frame[3] <= 100:
        return frame[3]
    return None


def infinity_mouse_offline(status) -> bool:
    # Windows 会把 0 号报告头放在载荷前，断开标记位于载荷第 4 字节。
    return bool(status and len(status) == 65 and status[0] == 0 and status[1] == 0 and status[5] == 1)


def infinity_send(dev, command: int, argument: int = 0) -> None:
    packet = bytearray(65)
    packet[1:3] = bytes((command, argument))
    if command == MOUSE_BATTERY:
        packet[8] = 0xFF - MOUSE_BATTERY
    if dev.send_feature_report(packet) != len(packet):
        raise OSError("AM Infinity feature report was not sent")
    time.sleep(0.005)


def infinity_reply(dev, command: int) -> bytes:
    infinity_send(dev, command)
    time.sleep(SETTLE_S)
    reply = dev.get_feature_report(0, 65)
    return bytes(reply) if reply and len(reply) == 65 and reply[0] == 0 else b""


def infinity_wait(dev, ready) -> bool:
    # 接收器可能先回旧状态。只等有限次数，避免拖住同批设备的采集。
    for _ in range(4):
        status = infinity_reply(dev, STATUS_POLL_OPCODE)
        if infinity_mouse_offline(status):
            return False
        if status and ready(status):
            return True
        time.sleep(0.05)
    return False


def read_infinity_mouse_charge(dev) -> Optional[int]:
    infinity_send(dev, RELAY_OPEN, 5)
    charge = None
    try:
        if not infinity_wait(dev, lambda s: s[6] == 1 or (s[1] == 0 and s[5] == 0 and s[7] == 2)):
            return None
        infinity_send(dev, RELAY_LENGTH, 64)
        infinity_send(dev, MOUSE_BATTERY)
        if not infinity_wait(dev, lambda s: s[1] in (1, MOUSE_BATTERY)):
            return None
        reply = infinity_reply(dev, RELAY_FETCH)
        if reply and reply[1] == MOUSE_BATTERY and reply[3] != 0 and reply[4] <= 100:
            charge = reply[4]
        return charge
    finally:
        if charge is None:
            try:
                infinity_send(dev, RELAY_OPEN)
            except (OSError, ValueError):
                pass


class AmInfinityProvider(Provider):
    name = "am_infinity"

    def __init__(self):
        self._diag: List[str] = []
        self._last: Optional[Tuple[int, float]] = None    # (charge, when)

    def _read(self, path: bytes, infinity: bool) -> Optional[int]:
        dev = hid.device()
        try:
            dev.open_path(path)
        except (OSError, IOError) as e:
            self._diag.append(f"    open: {e}")
            return None
        try:
            lengths = (65,) if infinity else POLL_LENGTHS
            report = 0 if infinity else STATUS_REPORT_ID
            for length in lengths:
                poll = [0x00, STATUS_POLL_OPCODE] + [0x00] * (length - 2)
                try:
                    if dev.send_feature_report(poll) != length:
                        continue
                except (OSError, ValueError) as e:
                    self._diag.append(f"    send (len={length}): {e}")
                    continue
                time.sleep(SETTLE_S)
                try:
                    resp = dev.get_feature_report(report, 65)
                except (OSError, ValueError):
                    continue
                if infinity and infinity_mouse_offline(resp):
                    return None
                charge = parse_infinity_charge(resp) if infinity else parse_charge(resp)
                if charge is not None:
                    self._diag.append(f"    reply: {hexdump(resp, 10)}")
                    return charge
            if infinity:
                try:
                    charge = read_infinity_mouse_charge(dev)
                except (OSError, ValueError) as e:
                    self._diag.append(f"    battery relay: {e}")
                else:
                    if charge is not None:
                        return charge
            self._diag.append("    no charge in the status report (mouse off or "
                              "asleep, or the 2.4G link is not up)")
            return None
        finally:
            try:
                dev.close()
            except Exception:
                pass

    def poll(self) -> List[DeviceStatus]:
        self._diag = []
        if hid is None:
            return []
        try:
            infos = hidlist.enumerate(VID)
        except Exception as e:  # pragma: no cover
            log.warning("hid.enumerate(am_infinity): %s", e)
            return []
        ifaces = [d for d in infos if d.get("product_id") == PID]
        if not ifaces:
            return []
        self._diag.append(f"[AM Infinity] pid={PID:04x} "
                          f"'{(ifaces[0].get('product_string') or '').strip()}'")

        infinity = any((row.get("product_string") or "").strip().casefold() == NAME.casefold()
                       for row in ifaces)
        name = NAME if infinity else SHARED_NAME
        d = control_collection([row for row in ifaces
                                if not infinity or row.get("interface_number") == 2])
        if d is None:
            self._diag.append(f"  no {CONTROL_USAGE_PAGE:04x}:{CONTROL_USAGE:04x} "
                              f"collection: nothing sent")
        else:
            self._diag.append(f"  iface={d.get('interface_number')} usage="
                              f"{d.get('usage_page', 0):04x}:{d.get('usage', 0):04x}")
            charge = self._read(d["path"], infinity)
            if charge is not None:
                self._last = (charge, time.time())
                return [DeviceStatus("am_infinity", name, charge, False, True,
                                     "am_infinity", kind="mouse", charging_known=False)]

        # Silent receiver: it cannot tell a sleeping mouse from a switched-off
        # one, so the last value stays (greyed out) for a while, then the icon
        # is hidden and comes back with the next reading.
        if self._last and time.time() - self._last[1] < ASLEEP_KEEP:
            return [DeviceStatus("am_infinity", name, self._last[0], False, False,
                                 "am_infinity", kind="mouse", charging_known=False)]
        return []

    def diagnostics(self) -> List[str]:
        return list(self._diag)
