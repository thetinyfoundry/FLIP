"""Disegna il logo di FLIP nelle misure richieste da Microsoft Store e crea src/Flip/Flip.ico.

Il logo è quello di docs/assets/flip-logo.svg: quadrato arrotondato arancione (raggio 23 su 100)
con la F bianca spostata di (5, 3). Uso: python src/Store/make_assets.py
"""
from pathlib import Path
from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "src" / "Store" / "Assets"
ICON = ROOT / "src" / "Flip" / "Flip.ico"
ORANGE = (0xFF, 0x7D, 0x1B, 255)
WHITE = (255, 255, 255, 255)
RADIUS = 23
SHIFT = (5, 3)
# I due pezzi della F nel disegno 100 x 100 (tracciato SVG "M20 20H82L65 37H20Z M20 44H65L48 61H38V81H20Z").
F_SHAPES = [
    [(20, 20), (82, 20), (65, 37), (20, 37)],
    [(20, 44), (65, 44), (48, 61), (38, 61), (38, 81), (20, 81)],
]


def mark(size):
    scale = 8 if size < 512 else 4
    big = size * scale
    k = big / 100
    image = Image.new("RGBA", (big, big), ORANGE[:3] + (0,))
    draw = ImageDraw.Draw(image)
    draw.rounded_rectangle((0, 0, big - 1, big - 1), radius=RADIUS * k, fill=ORANGE)
    for shape in F_SHAPES:
        draw.polygon([((x + SHIFT[0]) * k, (y + SHIFT[1]) * k) for x, y in shape], fill=WHITE)
    return image.resize((size, size), Image.LANCZOS)


def canvas(width, height, share):
    image = Image.new("RGBA", (width, height), (0, 0, 0, 0))
    logo = mark(round(min(width, height) * share))
    image.paste(logo, ((width - logo.width) // 2, (height - logo.height) // 2))
    return image


def main():
    OUT.mkdir(exist_ok=True)
    for old in OUT.glob("*.png"):
        old.unlink()
    for scale in (100, 125, 150, 200, 400):
        for name, width, height, share in (
            ("Square44x44Logo", 44, 44, 0.96),
            ("Square71x71Logo", 71, 71, 0.58),
            ("Square150x150Logo", 150, 150, 0.48),
            ("Square310x310Logo", 310, 310, 0.48),
            ("Wide310x150Logo", 310, 150, 0.57),
            ("StoreLogo", 50, 50, 0.96),
        ):
            w, h = round(width * scale / 100 + 1e-6), round(height * scale / 100 + 1e-6)
            canvas(w, h, share).save(OUT / f"{name}.scale-{scale}.png", optimize=True)
    for size in (16, 20, 24, 30, 32, 36, 40, 48, 60, 64, 72, 80, 96, 256):
        for suffix in ("", "_altform-unplated", "_altform-lightunplated"):
            mark(size).save(OUT / f"Square44x44Logo.targetsize-{size}{suffix}.png", optimize=True)
    sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256]
    mark(256).save(ICON, format="ICO", sizes=[(s, s) for s in sizes])


if __name__ == "__main__":
    main()
