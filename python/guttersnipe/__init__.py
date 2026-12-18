"""Layout-aware PDF -> Markdown parser (Rust core, PyO3 bindings).

Re-exports the native extension's API so callers use
``guttersnipe.parse(...)`` as documented in the README.
"""

import importlib.util as _ilu
import os as _os
import platform as _platform
import sys as _sys
from pathlib import Path as _Path

# Worker parallelism spawns one `guttersnipe --worker` process per chunk. Inside
# a Python process `current_exe()` is the interpreter, so point the Rust side at
# the binary bundled in this package unless the caller already set it.
_pkg_dir = _Path(__file__).resolve().parent
_worker_exe = "guttersnipe.exe" if _sys.platform == "win32" else "guttersnipe"
_worker_bin = _pkg_dir / "bin" / _worker_exe
if not _os.environ.get("GUTTERSNIPE_WORKER_BIN") and _worker_bin.is_file():
    _os.environ["GUTTERSNIPE_WORKER_BIN"] = str(_worker_bin)

# Ensure the bundled worker (and in-process PDFium) can discover `pypdfium2_raw`
# inside the active Python environment without mutating `VIRTUAL_ENV` when
# `PDFIUM_LIB_PATH` is already resolved directly.
if not _os.environ.get("PDFIUM_LIB_PATH") and (
    _sys.platform != "linux" or _platform.machine().lower() not in ("x86_64", "amd64")
):
    _raw_spec = _ilu.find_spec("pypdfium2_raw")
    if _raw_spec and _raw_spec.submodule_search_locations:
        _lib_name = (
            "libpdfium.dylib"
            if _sys.platform == "darwin"
            else ("pdfium.dll" if _sys.platform == "win32" else "libpdfium.so")
        )
        _cand = _Path(_raw_spec.submodule_search_locations[0]) / _lib_name
        if _cand.is_file():
            _os.environ["PDFIUM_LIB_PATH"] = str(_cand)

if (
    not _os.environ.get("PDFIUM_LIB_PATH")
    and not _os.environ.get("VIRTUAL_ENV")
    and _Path(_sys.prefix).is_dir()
):
    _os.environ["VIRTUAL_ENV"] = _sys.prefix

from ._guttersnipe import ParseResult, parse, parse_batch, parse_bytes  # noqa: E402


def __getattr__(name: str) -> str:
    if name == "__version__":
        try:
            from importlib.metadata import version as _version

            return _version("guttersnipe")
        except Exception:  # pragma: no cover - source tree / editable install
            return "0.0.0+unknown"
    raise AttributeError(f"module {__name__!r} has no attribute {name!r}")


__all__ = ["ParseResult", "__version__", "parse", "parse_batch", "parse_bytes"]
