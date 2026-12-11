"""生成 Milora 的多尺寸应用图标。

用法（需要 Pillow）：

    python installer/make_icon.py

图标是深色圆角方块 + 白色字母 M，配一层青紫辉光；输出 16/24/32/48/64/128/256
七种尺寸，供 Windows 资源管理器、任务栏、开始菜单和系统托盘使用。

同一份图标会写两个位置：`app/assets/milora.ico`（exe 资源、安装器）和
`app/web/favicon.ico`（浏览器标签页，随 exe 内嵌）。
"""

from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter

ROOT = Path(__file__).resolve().parent.parent
OUTPUT = ROOT / "app" / "assets" / "milora.ico"
FAVICON = ROOT / "app" / "web" / "favicon.ico"

BASE = 1024
SIZES = [(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)]


def vertical_gradient(size: int, top: tuple[int, int, int], bottom: tuple[int, int, int]) -> Image.Image:
    image = Image.new("RGBA", (size, size))
    pixels = image.load()
    for y in range(size):
        ratio = y / max(size - 1, 1)
        color = tuple(round(top[i] + (bottom[i] - top[i]) * ratio) for i in range(3))
        for x in range(size):
            pixels[x, y] = (*color, 255)
    return image


def main() -> int:
    gradient = vertical_gradient(BASE, (26, 36, 80), (7, 11, 24))

    mask = Image.new("L", (BASE, BASE), 0)
    ImageDraw.Draw(mask).rounded_rectangle((28, 28, BASE - 28, BASE - 28), radius=224, fill=255)
    canvas = Image.new("RGBA", (BASE, BASE), (0, 0, 0, 0))
    canvas.paste(gradient, (0, 0), mask)

    draw = ImageDraw.Draw(canvas)

    # 内描边，让图标在浅色背景上也有边界。
    draw.rounded_rectangle((44, 44, BASE - 44, BASE - 44), radius=210, outline=(124, 140, 255, 120), width=10)

    # 底部的青紫装饰条。
    draw.rounded_rectangle((196, 812, BASE - 196, 852), radius=20, fill=(34, 211, 238, 210))

    # 白色 M：两段竖线 + 中间折线，圆角端点。
    points = [(272, 750), (272, 300), (512, 600), (752, 300), (752, 750)]
    draw.line(points, fill=(255, 255, 255, 255), width=104, joint="curve")
    radius = 52
    for x, y in (points[0], points[-1]):
        draw.ellipse((x - radius, y - radius, x + radius, y + radius), fill=(255, 255, 255, 255))

    # 青紫辉光：复制 M 的亮部，模糊后叠加。
    glow = Image.new("RGBA", (BASE, BASE), (0, 0, 0, 0))
    glow_draw = ImageDraw.Draw(glow)
    glow_draw.line(points, fill=(124, 140, 255, 220), width=118, joint="curve")
    for x, y in (points[0], points[-1]):
        glow_draw.ellipse((x - 59, y - 59, x + 59, y + 59), fill=(124, 140, 255, 220))
    glow = glow.filter(ImageFilter.GaussianBlur(42))
    canvas = Image.alpha_composite(glow, canvas)

    # 重新画一遍 M，避免辉光把白字染淡。
    draw = ImageDraw.Draw(canvas)
    draw.line(points, fill=(255, 255, 255, 255), width=104, joint="curve")
    for x, y in (points[0], points[-1]):
        draw.ellipse((x - radius, y - radius, x + radius, y + radius), fill=(255, 255, 255, 255))

    master = canvas.resize((256, 256), Image.LANCZOS)
    for output in (OUTPUT, FAVICON):
        output.parent.mkdir(parents=True, exist_ok=True)
        master.save(output, format="ICO", sizes=SIZES)
        print(f"wrote {output} ({output.stat().st_size} bytes)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
