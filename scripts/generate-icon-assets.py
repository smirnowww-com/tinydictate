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

    # 4. Индикатор записи на экране (HUD): 16 кадров пульса бордера из hud-icon.svg.
    # Кадр 0 имеет нулевую прозрачность кольца — это чистая статичная иконка для тишины.
    import math
    hud_base = (ASSETS / "hud-icon.svg").read_text()
    frames_dir = ASSETS / "hud-frames"
    if frames_dir.exists():
        shutil.rmtree(frames_dir)
    frames_dir.mkdir()

    ring_bgra_all = bytearray()
    with tempfile.TemporaryDirectory() as td:
        for i in range(16):
            t_wave = 0.5 - 0.5 * math.cos(2 * math.pi * i / 16)
            op = 0.0 if i == 0 else 0.88 * t_wave
            sw = 6.0 + 6.0 * t_wave
            inset = 124.0 - 6.0 * t_wave
            ring = (
                f'<rect x="{inset:.2f}" y="{inset:.2f}" width="{1024 - 2 * inset:.2f}" height="{1024 - 2 * inset:.2f}" '
                f'rx="182" fill="none" stroke="#5EEAD4" stroke-width="{sw:.2f}" stroke-opacity="{op:.3f}"/>'
            )
            svg = hud_base.replace("</svg>", ring + "\n</svg>")
            svg_path = Path(td) / f"frame-{i:02d}.svg"
            png_path = Path(td) / f"frame-{i:02d}.png"
            svg_path.write_text(svg)
            subprocess.run([
                str(CHROME), "--headless", "--no-first-run", "--no-default-browser-check",
                "--disable-gpu", "--hide-scrollbars", "--window-size=1024,1024",
                "--default-background-color=00000000", f"--screenshot={png_path}", f"file://{svg_path}",
            ], check=True, capture_output=True, timeout=60)
            full_im = Image.open(png_path).convert("RGBA")
            # Сохраняем PNG 256x256 для macOS (с полями squircle, как раньше)
            im_256 = full_im.resize((256, 256), Image.Resampling.LANCZOS)
            im_256.save(frames_dir / f"f{i:02d}.png", format="PNG", optimize=True)
            if i == 0:
                im_256.save(ASSETS / "hud-icon-256.png", format="PNG", optimize=True)
            # Для Windows — плотный 80x80 premultiplied BGRA кадр (смотрим точный размер squircle)
            bbox = full_im.getbbox()
            badge_only = full_im.crop(bbox) if bbox else full_im
            im_80 = fit_square(badge_only, 80, fill=1.0)
            ring_bgra_all += premultiplied_bgra(im_80)

    (ASSETS / "hud-frames-80.bgra").write_bytes(bytes(ring_bgra_all))

    # 4b. Глиф микрофона для кнопки записи в главном окне (мятный с прозрачными прорезями лого)
    mic_glyph = fit_square(render_svg(ASSETS / "mic-glyph.svg"), 256, fill=0.96)
    (ASSETS / "mic-glyph-256.rgba").write_bytes(mic_glyph.tobytes())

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
