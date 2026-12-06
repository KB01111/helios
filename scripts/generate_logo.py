"""Renders the Helios logo (dark blue space disc, orbit ring, four-point star) into every app asset.

Run from the repository root: python scripts/generate_logo.py  (needs Pillow). Keep assets/icon.svg in sync.
"""
import math
import random
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw, ImageFilter

ROOT = Path(__file__).resolve().parent.parent
ASSETS = ROOT / "src" / "Helios.Launcher" / "Assets"
SS = 4  # supersampling


def lerp(a, b, t):
    return tuple(int(round(a[i] + (b[i] - a[i]) * t)) for i in range(len(a)))


def radial(size, center, radius, inner, outer):
    img = Image.new("RGBA", (size, size))
    px = img.load()
    cx, cy = center
    for y in range(size):
        for x in range(size):
            t = min(1.0, math.hypot(x - cx, y - cy) / radius)
            px[x, y] = lerp(inner, outer, t ** 1.4)
    return img


def _disc(S):
    mask = Image.new("L", (S, S), 0)
    ImageDraw.Draw(mask).ellipse([S * .02, S * .02, S * .98, S * .98], fill=255)
    return mask


def star_points(cx, cy, outer, inner, rotation=0.0):
    points = []
    for i in range(8):
        angle = rotation + i * math.pi / 4 - math.pi / 2
        r = outer if i % 2 == 0 else inner
        points.append((cx + r * math.cos(angle), cy + r * math.sin(angle)))
    return points


def mark(size, plate=True, detail=None):
    """The logo at size x size, rendered supersampled. Small sizes drop the orbit and pinpoint stars to stay crisp."""
    detail = size >= 64 if detail is None else detail
    S = size * SS
    c = S / 2
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))

    if plate:
        # Deep space: navy core fading to near-black blue at the rim.
        base_small = radial(256, (256 * .42, 256 * .38), 256 * .78, (22, 52, 122, 255), (4, 9, 28, 255))
        base = base_small.resize((S, S), Image.BICUBIC)
        # A faint nebula glow behind the star.
        glow = Image.new("RGBA", (S, S), (0, 0, 0, 0))
        ImageDraw.Draw(glow).ellipse([c - S * .26, c - S * .26, c + S * .26, c + S * .26], fill=(70, 130, 255, 90))
        glow = glow.filter(ImageFilter.GaussianBlur(S * .09))
        base = Image.alpha_composite(base, glow)

        if not detail:
            img.paste(base, (0, 0), _disc(S))
    if plate and detail:
        # Pinpoint stars, fixed seed so builds are reproducible.
        rng = random.Random(7)
        dots = ImageDraw.Draw(base)
        for _ in range(14):
            a, d = rng.uniform(0, 2 * math.pi), rng.uniform(.22, .44)
            x, y = c + math.cos(a) * d * S, c + math.sin(a) * d * S
            r = S * rng.uniform(.004, .009)
            dots.ellipse([x - r, y - r, x + r, y + r], fill=(200, 220, 255, rng.randint(110, 210)))

        img.paste(base, (0, 0), _disc(S))

        # Thin orbit ring, tilted, brighter at the top-left like light catching it.
        ring = Image.new("RGBA", (S, S), (0, 0, 0, 0))
        rd = ImageDraw.Draw(ring)
        w = max(2, int(S * .014))
        rd.ellipse([c - S * .40, c - S * .17, c + S * .40, c + S * .17], outline=(120, 170, 255, 170), width=w)
        ring = ring.rotate(-24, resample=Image.BICUBIC, center=(c, c))
        # Hide the part of the orbit that passes behind the star's centre for depth.
        cut = Image.new("L", (S, S), 255)
        ImageDraw.Draw(cut).ellipse([c - S * .11, c - S * .11, c + S * .11, c + S * .11], fill=0)
        ring.putalpha(ImageChops.multiply(ring.getchannel("A"), cut))
        img = Image.alpha_composite(img, ring)

    # The star: white core shading to ice blue, with a soft halo.
    halo = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    k = 1.0 if detail else 1.12
    ImageDraw.Draw(halo).polygon(star_points(c, c, S * .34 * k, S * .085 * k), fill=(150, 195, 255, 150))
    halo = halo.filter(ImageFilter.GaussianBlur(S * .03))
    img = Image.alpha_composite(img, halo)

    star_mask = Image.new("L", (S, S), 0)
    ImageDraw.Draw(star_mask).polygon(star_points(c, c, S * .33 * k, S * .075 * k), fill=255)
    fill = radial(256, (128, 128), 256 * .5, (255, 255, 255, 255), (150, 196, 255, 255)).resize((S, S), Image.BICUBIC)
    star = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    star.paste(fill, (0, 0), star_mask)
    img = Image.alpha_composite(img, star)

    return img.resize((size, size), Image.LANCZOS)


def canvas(width, height, mark_size, plate=True):
    out = Image.new("RGBA", (width, height), (0, 0, 0, 0))
    m = mark(mark_size, plate)
    out.alpha_composite(m, ((width - mark_size) // 2, (height - mark_size) // 2))
    return out


def main():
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
