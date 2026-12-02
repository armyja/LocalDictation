from pathlib import Path
import sys

from local_dictation.__main__ import main


def run() -> int:
    model = Path(sys.executable).resolve().parent / "model"
    if sys.argv[1:] == ["--self-test"]:
        import keyboard
        import sounddevice
        import tkinter

        tcl_version = tkinter.Tcl().eval("info patchlevel")
        print(f"Tcl {tcl_version}, Tk {tkinter.TkVersion}, "
              f"{sounddevice.get_portaudio_version()[1]}, {keyboard.__name__}")
        sys.argv[1:] = ["--model", str(model), "wav", str(model / "test_wavs" / "0.wav"), "--partials"]
    elif len(sys.argv) == 1:
        sys.argv.extend(["--model", str(model), "live"])
    return main()


if __name__ == "__main__":
    raise SystemExit(run())
