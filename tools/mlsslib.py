"""Shared helpers for the MLSS recomp tools. Pure stdlib (+ optional capstone)."""
import bisect, hashlib, pathlib, re, struct, sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
ROM_BASE = 0x08000000
DISPATCH_C = ROOT / "recomp-mlss/generated_c/dispatch_table.c"

def load_rom(path):
    data = pathlib.Path(path).read_bytes()
    return data

def rom_header(rom):
    return {
        "title": rom[0xA0:0xAC].rstrip(b"\0").decode("ascii", "replace"),
        "game_code": rom[0xAC:0xB0].decode("ascii", "replace"),
        "maker": rom[0xB0:0xB2].decode("ascii", "replace"),
        "fixed96": rom[0xB2] == 0x96,
        "version": rom[0xBC],
        "complement_ok": ((-(sum(rom[0xA0:0xBD]) + 0x19)) & 0xFF) == rom[0xBD],
    }

def rom_read(rom, addr, n):
    off = addr - ROM_BASE
    if off < 0 or off + n > len(rom):
        raise ValueError(f"address {addr:#x}+{n} outside ROM ({len(rom):#x} bytes)")
    return rom[off:off + n]

class DispatchTable:
    """(pc, thumb, alias, func) rows parsed from the generated C table."""
    def __init__(self, path=DISPATCH_C):
        txt = pathlib.Path(path).read_text(errors="replace")
        rows = [(int(m[1], 16), int(m[2]), int(m[3]), m[4]) for m in
                re.finditer(r"\{0x([0-9A-Fa-f]+)u,\s*(\d)u,\s*(\d)u,\s*(\w+)\}", txt)]
        self.rows = sorted(rows)
        self._keys = [(r[0], r[1]) for r in self.rows]
        self.by_func = {}
        for pc, t, al, f in self.rows:
            self.by_func.setdefault((f, t), []).append(pc)

    def exact(self, pc, thumb):
        i = bisect.bisect_left(self._keys, (pc & ~1, int(thumb)))
        if i < len(self._keys) and self._keys[i] == (pc & ~1, int(thumb)):
            return self.rows[i]
        return None

    def containing(self, pc, thumb):
        """Nearest dispatch entry at or below pc (same mode) and its distance."""
        i = bisect.bisect_right(self._keys, (pc & ~1, int(thumb))) - 1
        while i >= 0:
            if self.rows[i][1] == int(thumb):
                return self.rows[i], (pc & ~1) - self.rows[i][0]
            i -= 1
        return None, None

    def primary_range(self, func, thumb):
        pcs = self.by_func.get((func, int(thumb)))
        return (min(pcs), max(pcs)) if pcs else None

def capstone_md(thumb):
    try:
        import capstone
    except ImportError:
        sys.exit("pip install capstone")
    return capstone.Cs(capstone.CS_ARCH_ARM, capstone.CS_MODE_THUMB if thumb else capstone.CS_MODE_ARM)
