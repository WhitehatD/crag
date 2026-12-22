"""The clock of fake_now.mjs for Python programs: Python loads a file of this name by itself when its folder is on PYTHONPATH.
AB_NOW_FILE names a file holding the replayed time (an ISO instant), read again as the replay moves on. datetime, date, time.time()
and the times of the files a program writes all follow it, because a memory made of files takes a note's day from its file."""
import ctypes, datetime, gc, os, sys, time

_real, _day, _time, _replace, _file = datetime.datetime, datetime.date, time.time, os.replace, os.environ.get("AB_NOW_FILE")
_held = [0.0, None]


def _now():
    """Seconds since 1970 in the replay, or the real ones when no replayed time can be read."""
    if _file and time.monotonic() - _held[0] > 0.02:
        try:
            with open(_file, encoding="utf-8") as f:
                _held[:] = time.monotonic(), _real.fromisoformat(f.read().strip().replace("Z", "+00:00")).timestamp()
        except (OSError, ValueError):
            pass  # being written this moment: the last one stands
    return _time() if _held[1] is None else _held[1]


def _teach(kind, **how):
    """Give a built-in class other methods of these names. The class itself stays the one every library compares with, builds on and pickles:
    a stand-in class breaks the first of them that gives a subclass a metaclass of its own (pydantic does)."""
    held = gc.get_referents(kind.__dict__)[0]
    for name, f in how.items():
        held[name] = classmethod(f)
    ctypes.pythonapi.PyType_Modified(ctypes.py_object(kind))


def _written(src, dst, **k):
    """A finished file put in its place carries the replayed time; a rewritten one keeps the day it was made."""
    try:
        made = os.stat(dst).st_birthtime
    except (OSError, AttributeError):
        made = _now()
    _replace(src, dst, **k)
    if _held[1] is not None:
        try:
            os.utime(dst, (_now(), _now()))
            _birth(os.fspath(dst), min(made, _now()))
        except OSError:
            pass


def _birth(path, at):
    if sys.platform != "win32":
        return
    from ctypes import wintypes
    k = ctypes.WinDLL("kernel32")
    k.CreateFileW.restype = wintypes.HANDLE
    h = k.CreateFileW(str(path), 0x100, 7, None, 3, 0x02000000, None)  # the right to write its attributes, shared with everybody
    if h not in (None, wintypes.HANDLE(-1).value):
        n = int((at + 11644473600) * 10_000_000)
        k.SetFileTime(wintypes.HANDLE(h), ctypes.byref(wintypes.FILETIME(n & 0xFFFFFFFF, n >> 32)), None, None)
        k.CloseHandle(wintypes.HANDLE(h))


if _file:
    _utc = datetime.timezone.utc
    _teach(_real, now=lambda cls, tz=None: cls.fromtimestamp(_now(), tz), utcnow=lambda cls: cls.fromtimestamp(_now(), _utc).replace(tzinfo=None), today=lambda cls: cls.fromtimestamp(_now()))
    _teach(_day, today=lambda cls: cls.fromtimestamp(_now()))
    time.time, os.replace = _now, _written
