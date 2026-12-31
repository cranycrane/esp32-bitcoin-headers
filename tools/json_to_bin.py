"""Převede období z github.com/bitcoincc/headers (JSON) na čistých 80 bajtů na hlavičku.

Použití: python3 json_to_bin.py SLOŽKA_EPOCH VÝSTUP.bin [OD_VÝŠKY] [PO_VÝŠKU včetně]
"""
import json
import struct
import sys
from pathlib import Path

src, dst = Path(sys.argv[1]), sys.argv[2]
lo = int(sys.argv[3]) if len(sys.argv) > 3 else 0
hi = int(sys.argv[4]) if len(sys.argv) > 4 else 1 << 32

with open(dst, "wb") as out:
    expected = lo
    for path in sorted(src.glob("*.json"), key=lambda p: int(p.stem)):
        epoch = int(path.stem)
        if epoch * 2016 > hi or (epoch + 1) * 2016 <= lo:
            continue
        for h in json.loads(path.read_text())["headers"]:
            if not lo <= h["height"] <= hi:
                continue
            assert h["height"] == expected, f"chybí výška {expected}"
            expected += 1
            out.write(struct.pack("<I", h["version"] & 0xFFFFFFFF))
            out.write(bytes.fromhex(h["prev_block"])[::-1])
            out.write(bytes.fromhex(h["merkle_root"])[::-1])
            out.write(struct.pack("<III", h["timestamp"], int(h["bits"], 16), h["nonce"]))
