"""Build the Launcher assets from the desktop mark (requires Pillow and resvg-py)."""
from io import BytesIO
from pathlib import Path

from PIL import Image
from resvg_py import svg_to_bytes

ROOT = Path(__file__).resolve().parent.parent
ASSETS = ROOT / "src" / "Helios.Launcher" / "Assets"
MARK = ROOT / "native/shell/helios-gpui-shell/assets/icons/helios.svg"


def app_icon():
    svg = MARK.read_text(encoding="utf-8").replace("currentColor", "#64edf1")
    return svg.replace('width="24" height="24"', 'width="512" height="512"').replace(
        "<path", '<rect width="24" height="24" rx="6" fill="#10232a"/>\n  <path', 1
    )


def mark(size):
    png = svg_to_bytes(svg_string=app_icon(), width=size * 4, height=size * 4)
    return Image.open(BytesIO(png)).convert("RGBA").resize((size, size), Image.Resampling.LANCZOS)


def canvas(width, height, mark_size):
    out = Image.new("RGBA", (width, height), (0, 0, 0, 0))
    out.alpha_composite(mark(mark_size), ((width - mark_size) // 2, (height - mark_size) // 2))
    return out


def main():
    (ROOT / "assets/icon.svg").write_text(app_icon(), encoding="utf-8")
    jobs = {
        "Square150x150Logo.scale-200.png": (300, 300, 300),
        "Square44x44Logo.scale-200.png": (88, 88, 88),
        "Square44x44Logo.targetsize-24_altform-unplated.png": (24, 24, 24),
        "Square44x44Logo.targetsize-48_altform-lightunplated.png": (48, 48, 48),
        "LockScreenLogo.scale-200.png": (48, 48, 48),
        "StoreLogo.png": (50, 50, 50),
        "Wide310x150Logo.scale-200.png": (620, 300, 300),
        "SplashScreen.scale-200.png": (1240, 600, 300),
    }
    for name, (w, h, m) in jobs.items():
        canvas(w, h, m).save(ASSETS / name)
    sizes = [16, 24, 32, 48, 64, 128, 256]
    frames = [mark(n) for n in sizes]
    frames[-1].save(ASSETS / "AppIcon.ico", sizes=[(n, n) for n in sizes], append_images=frames[:-1])
    mark(512).save(ROOT / "assets" / "icon.png")


if __name__ == "__main__":
    main()
