#!/usr/bin/env python3
"""Reproducible generator for the GoPro HERO (2014, Ambarella A7LS, FW HD3.20.01.09)
172-byte Thumb-1 UVC Extension Unit (ID 10, CS=6) Control Bridge ("GPW1")
and the corresponding Ambarella ashram/autoexec scripts.

Usage:
    python scripts/build_xu_bridge.py
    python scripts/build_xu_bridge.py --write-camera-scripts
"""

import argparse
import hashlib
import os
import struct
import sys

BASE = 0xC070AFA0
REPLY_BUF = 0xC070B060
UVC_SEND_EP0_RESP = 0xC03683BB  # Thumb bit set (0xc03683ba | 1)
TEMP_BUF = 0xC0D447E0
MIN_WRITE_ADDR = 0xC0520000
GPW1_MAGIC = 0x31575047  # "GPW1"


class ThumbAsm:
    def __init__(self, base: int):
        self.base = base
        self.code = bytearray()
        self.labels = {}
        self.fixups = []
        self.lits = []

    def pc(self) -> int:
        return self.base + len(self.code)

    def label(self, name: str) -> None:
        self.labels[name] = self.pc()

    def emit16(self, hw: int) -> None:
        self.code += struct.pack("<H", hw & 0xFFFF)

    def emit32(self, w: int) -> None:
        self.code += struct.pack("<I", w & 0xFFFFFFFF)

    def ldr_lit(self, rt: int, val: int) -> None:
        lbl = f"_lit_{len(self.lits)}"
        self.lits.append((val, lbl))
        self.fixups.append(("ldr_pc", len(self.code), rt, lbl))
        self.emit16(0)

    def b_cond(self, cond: int, lbl: str) -> None:
        self.fixups.append(("b_cond", len(self.code), cond, lbl))
        self.emit16(0)

    def b_uncond(self, lbl: str) -> None:
        self.fixups.append(("b_uncond", len(self.code), 0, lbl))
        self.emit16(0)

    def finish(self) -> bytes:
        if len(self.code) % 4 != 0:
            self.emit16(0x46C0)  # nop
        lit_addr = {}
        for val, lbl in self.lits:
            if val not in lit_addr:
                lit_addr[val] = self.pc()
                self.emit32(val)
            self.labels[lbl] = lit_addr[val]
        for kind, off, arg, lbl in self.fixups:
            pc = self.base + off
            dst = self.labels[lbl]
            if kind == "ldr_pc":
                base_pc = (pc + 4) & ~3
                diff = dst - base_pc
                assert diff >= 0 and diff % 4 == 0 and (diff // 4) <= 255
                hw = 0x4800 | (arg << 8) | (diff // 4)
            elif kind == "b_cond":
                diff = dst - (pc + 4)
                assert diff % 2 == 0 and -256 <= diff <= 254
                hw = 0xD000 | (arg << 8) | ((diff >> 1) & 0xFF)
            elif kind == "b_uncond":
                diff = dst - (pc + 4)
                assert diff % 2 == 0 and -2048 <= diff <= 2046
                hw = 0xE000 | ((diff >> 1) & 0x7FF)
            else:
                raise ValueError(kind)
            struct.pack_into("<H", self.code, off, hw)
        return bytes(self.code)


def build_gpw1_blob() -> tuple[bytes, int]:
    eq, ne, hs = 0, 1, 2
    a = ThumbAsm(BASE)

    # Entry: r0 = usb_setup_pkt*, r1 = payload_buf*
    a.emit16(0xB5F8)  # push {r3, r4, r5, r6, r7, lr}
    a.emit16(0x1C05)  # movs r5, r0
    a.emit16(0x1C0E)  # movs r6, r1
    a.ldr_lit(4, REPLY_BUF)
    a.ldr_lit(7, UVC_SEND_EP0_RESP)
    a.emit16(0x786A)  # ldrb r2, [r5, #1] (bRequest)

    a.emit16(0x2A01)  # cmp r2, #1 (SET_CUR)
    a.b_cond(eq, "set_cur")
    a.emit16(0x2A85)  # cmp r2, #0x85 (GET_LEN)
    a.b_cond(eq, "get_len")
    a.emit16(0x2A86)  # cmp r2, #0x86 (GET_INFO)
    a.b_cond(eq, "get_info")

    # GET_CUR / GET_MIN / GET_MAX / GET_RES / GET_DEF: return 24-byte reply buffer
    a.ldr_lit(3, GPW1_MAGIC)
    a.emit16(0x6023)  # str r3, [r4, #0]
    a.emit16(0x1C20)  # movs r0, r4
    a.b_uncond("send_reply")

    a.label("get_len")
    a.ldr_lit(0, TEMP_BUF)
    a.emit16(0x2318)  # movs r3, #24
    a.emit16(0x6003)  # str r3, [r0, #0]
    a.b_uncond("send_reply")

    a.label("get_info")
    a.ldr_lit(0, TEMP_BUF)
    a.emit16(0x2303)  # movs r3, #3 (GET | SET)
    a.emit16(0x6003)  # str r3, [r0, #0]

    a.label("send_reply")
    a.emit16(0x88E9)  # ldrh r1, [r5, #6] (wLength)
    a.emit16(0x466A)  # mov r2, sp
    a.emit16(0x47B8)  # blx r7
    a.emit16(0xBDF8)  # pop {r3, r4, r5, r6, r7, pc}

    # SET_CUR: payload words = [op, a0, a1, a2, a3, a4]
    a.label("set_cur")
    a.ldr_lit(3, GPW1_MAGIC)
    a.emit16(0x6023)  # str r3, [r4, #0]
    a.emit16(0x6830)  # ldr r0, [r6, #0] (op)
    a.emit16(0x6060)  # str r0, [r4, #4] (last_op)
    a.emit16(0x6875)  # ldr r5, [r6, #4] (a0)

    # op == 1: READ32 -> reads 2x u32 at [a0], [a0+4] into reply[2], reply[3]
    a.emit16(0x2801)
    a.b_cond(ne, "chk_write")
    a.emit16(0x682B)
    a.emit16(0x60A3)
    a.emit16(0x686B)
    a.emit16(0x60E3)
    a.b_uncond("ack_zero")

    # op == 2: WRITE -> if a0 >= 0xc0520000, write width a1 (1/2/4) val a2
    a.label("chk_write")
    a.emit16(0x2802)
    a.b_cond(ne, "chk_call")
    a.ldr_lit(3, MIN_WRITE_ADDR)
    a.emit16(0x429D)  # cmp r5, r3
    a.b_cond(hs, "do_write")
    a.emit16(0x2300)
    a.emit16(0x43DB)  # mvns r3, r3 (-1)
    a.emit16(0x60A3)
    a.b_uncond("ack_zero")

    a.label("do_write")
    a.emit16(0x68B2)  # width
    a.emit16(0x68F3)  # val
    a.emit16(0x2A01)
    a.b_cond(ne, "w_chk2")
    a.emit16(0x702B)  # strb
    a.b_uncond("w_ok")
    a.label("w_chk2")
    a.emit16(0x2A02)
    a.b_cond(ne, "w_do4")
    a.emit16(0x802B)  # strh
    a.b_uncond("w_ok")
    a.label("w_do4")
    a.emit16(0x602B)  # str
    a.label("w_ok")
    a.emit16(0x2300)
    a.emit16(0x60A3)
    a.b_uncond("ack_zero")

    # op == 3: CALL4 -> call thumb/arm fn a0(a1, a2, a3, a4), store r0 into reply[2]
    a.label("chk_call")
    a.emit16(0x2803)
    a.b_cond(ne, "ack_zero")
    a.emit16(0x68B0)
    a.emit16(0x68F1)
    a.emit16(0x6932)
    a.emit16(0x6973)
    a.emit16(0x47A8)  # blx r5
    a.emit16(0x60A0)

    a.label("ack_zero")
    a.emit16(0x2000)
    a.emit16(0x2100)
    a.emit16(0x2200)
    a.emit16(0x47B8)
    a.emit16(0xBDF8)

    blob = a.finish()
    assert BASE + len(blob) <= REPLY_BUF
    code_end = a.labels["_lit_0"] - BASE
    return blob, code_end


def build_ash_lines(blob: bytes) -> list[str]:
    lines = [
        r"cp d:\gpw_override.ash a:\autoexec.ash",
        "sleep 3",
        "writeb 0xc09de9e8 7",
        "writeb 0xc09de9fb 4",
        "writel 0xc073d664 0",
        "writel 0xc052d10c 0x04380780",
        "writel 0xc052d558 0x04380780",
        "writeb 0xc070c955 0x00",
        "writeb 0xc070c956 0x00",
        "writeb 0xc070c957 0x10",
        "writeb 0xc070c958 0x00",
    ]
    for off in range(0, len(blob), 4):
        w = struct.unpack_from("<I", blob, off)[0]
        lines.append(f"writel {BASE + off:#010x} {w:#010x}")
    lines.extend([
        f"writel {REPLY_BUF:#010x} {GPW1_MAGIC:#010x}",
        f"writel {REPLY_BUF + 4:#010x} 0",
        f"writel {REPLY_BUF + 8:#010x} 0",
        f"writel {REPLY_BUF + 12:#010x} 0",
        f"writel {REPLY_BUF + 16:#010x} 0",
        f"writel {REPLY_BUF + 20:#010x} 0",
        "cpu dcache off",
        "cpu dcache on",
        "cpu icache off",
        "cpu icache on",
        f"writel 0xc070b3dc {BASE | 1:#010x}",
        "sleep 2",
        "writeb 0xc09de9e8 7",
        "writeb 0xc09de9fb 4",
        "writel 0xc073d664 0",
        "writel 0xc052d10c 0x04380780",
        "writel 0xc052d558 0x04380780",
        f"writel 0xc070b3dc {BASE | 1:#010x}",
        "t app msg 0xf0010335 0 0",
    ])
    return lines


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--write-camera-scripts",
        action="store_true",
        help="Write generated gpw_payload.ash and update/gpw_override.ash under scripts/camera/",
    )
    args = parser.parse_args()

    blob, code_end = build_gpw1_blob()
    lines = build_ash_lines(blob)
    script_bytes = ("\n".join(lines) + "\n").encode("ascii")
    sha = hashlib.sha256(script_bytes).hexdigest()

    print(f"GPW1 blob: {len(blob)} B ({BASE:#x}..{BASE + len(blob):#x}), code={code_end} B")
    print(f"ASH script: {len(script_bytes)} B, SHA256={sha}")

    try:
        from capstone import Cs, CS_ARCH_ARM, CS_MODE_THUMB

        md = Cs(CS_ARCH_ARM, CS_MODE_THUMB)
        print("Capstone verification:")
        for ins in md.disasm(blob[:code_end], BASE):
            print(f"  {ins.address:#010x}: {ins.bytes.hex():8s} {ins.mnemonic:8s} {ins.op_str}")
    except ImportError:
        print("(capstone not installed; skipping disassembly listing)")

    if args.write_camera_scripts:
        root = os.path.dirname(os.path.abspath(__file__))
        targets = [
            os.path.join(root, "camera", "install", "gpw_payload.ash"),
            os.path.join(root, "camera", "update", "gpw_override.ash"),
        ]
        for path in targets:
            os.makedirs(os.path.dirname(path), exist_ok=True)
            with open(path, "wb") as f:
                f.write(script_bytes)
            print(f"Wrote {path} ({len(script_bytes)} B)")

    return 0


if __name__ == "__main__":
    sys.exit(main())
