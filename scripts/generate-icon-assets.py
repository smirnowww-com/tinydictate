#!/usr/bin/env python3
"""Пересобирает бинарные иконки в src/assets/ из исходных SVG (icon.svg и icon-macos-template.svg).

Инструмент разработчика (запускается вручную при смене логотипа, в сборке не вызывается):
  1) SVG рендерится в PNG 1024x1024 через Chrome headless (на macOS: /Applications/Google Chrome.app);
  2) из цветного значка делаются RGBA-буферы для окна/трея Windows, PNG для HUD, AppIcon.icns и icon.ico;
  3) из символа icon-macos-template.svg делается монохромный RGBA с формой в альфа-канале (шаблон строки меню macOS).
"""
from pathlib import Path
import shutil
import subprocess
import tempfile
from PIL import Image

ROOT = Path(__file__).resolve().parent.parent
ASSETS = ROOT / "src" / "assets"
CHROME = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"


def render_svg(svg_path: Path) -> Image.Image:
    with tempfile.TemporaryDirectory() as td:
        out_png = Path(td) / "out.png"
        subprocess.run([
            str(CHROME), "--headless", "--no-first-run", "--no-default-browser-check",
            "--disable-gpu", "--hide-scrollbars", "--window-size=1024,1024",
            "--default-background-color=00000000", f"--screenshot={out_png}", f"file://{svg_path}",
        ], check=True, capture_output=True, timeout=60)
        return Image.open(out_png).convert("RGBA").crop(Image.open(out_png).convert("RGBA").getbbox())


def fit_square(img: Image.Image, canvas_px: int, fill: float = 1.0) -> Image.Image:
    """Вписывает изображение в квадрат canvas_px без искажения пропорций (fill — доля поля под картинку)."""
    target = int(round(canvas_px * fill))
    scale = min(target / img.width, target / img.height)
    resized = img.resize((max(1, round(img.width * scale)), max(1, round(img.height * scale))), Image.Resampling.LANCZOS)
    canvas = Image.new("RGBA", (canvas_px, canvas_px), (0, 0, 0, 0))
    canvas.paste(resized, ((canvas_px - resized.width) // 2, (canvas_px - resized.height) // 2), resized)
    return canvas


def premultiplied_bgra(img: Image.Image) -> bytes:
    out = bytearray()
    for r, g, b, a in img.getdata():
        out += bytes(((b * a + 127) // 255, (g * a + 127) // 255, (r * a + 127) // 255, a))
    return bytes(out)


def main() -> None:
    badge = render_svg(ASSETS / "icon.svg")              # скруглённый квадрат без внешних полей
    sym = render_svg(ASSETS / "icon-macos-template.svg")  # только силуэт t + столбики

    # 1. Иконка окна / задачника (RGBA 128x128, стандартные поля macOS вокруг квадрата)
    app_icon = fit_square(badge, 128, fill=0.78)
    (ASSETS / "app-icon-128.rgba").write_bytes(app_icon.tobytes())

    # 2. Цветная иконка трея Windows (32x32, плотная — квадрат почти на всю площадь)
    win_tray = fit_square(badge, 32, fill=0.98)
    (ASSETS / "tray-win-32.rgba").write_bytes(win_tray.tobytes())

    # 3. Монохромный шаблон строки меню macOS: RGB белый, форма задаётся альфой (64x64)
    t_mask = fit_square(sym, 64, fill=0.86).getchannel("A")
    mac_tray = Image.new("RGBA", (64, 64), (255, 255, 255, 0))
    mac_tray.putalpha(t_mask)
    (ASSETS / "tray-mac-64.rgba").write_bytes(mac_tray.tobytes())

    # 4. Иконка для нативного HUD на экране: PNG 256x256 (AppKit декодирует сам) и BGRA 80x80 (Win32)
    hud_img = fit_square(badge, 256, fill=1.0)
    hud_img.save(ASSETS / "hud-icon-256.png", format="PNG", optimize=True)
    hud_win = fit_square(badge, 80, fill=1.0)
    (ASSETS / "hud-win-80.bgra").write_bytes(premultiplied_bgra(hud_win))

    # 5. Полный AppIcon.icns для .app через системный iconutil
    with tempfile.TemporaryDirectory() as td:
        iconset = Path(td) / "AppIcon.iconset"
        iconset.mkdir()
        for base in (16, 32, 128, 256, 512):
            src_px = fit_square(badge, base * 2, fill=0.78)
            src_px.resize((base, base), Image.Resampling.LANCZOS).save(iconset / f"icon_{base}x{base}.png")
            src_px.save(iconset / f"icon_{base}x{base}@2x.png")
        subprocess.run(["iconutil", "-c", "icns", str(iconset), "-o", str(ASSETS / "AppIcon.icns")], check=True)

    # 6. Мульти-размерный .ico для Windows (ресурс для будущей сборки exe)
    ico_master = fit_square(badge, 256, fill=0.92)
    ico_master.save(ASSETS / "icon.ico", format="ICO", sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)])

    print("Иконки пересобраны в", ASSETS)


if __name__ == "__main__":
    main()
