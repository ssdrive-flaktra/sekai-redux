import io
import sys
from pathlib import Path

import UnityPy
from PIL import Image

UnityPy.config.FALLBACK_UNITY_VERSION = "2022.3.62f2"

path, style = sys.argv[1:]
data = Path(path).read_bytes()
if data.startswith(b"\x10\0\0\0"):
    data = bytearray(data[4:])
    if len(data) < 128:
        raise ValueError("Truncated bundle")
    for idx in range(128):
        if idx % 8 < 5:
            data[idx] ^= 0xFF
    data = bytes(data)
if not data.startswith(b"UnityFS\0"):
    raise ValueError("Not a UnityFS bundle")

bundle = UnityPy.load(data)
names = ("card_after_training", "card_normal") if style == "trained" else ("card_normal",)
images = {
    obj.peek_name().lower(): obj
    for obj in bundle.objects
    if obj.type.name == "Texture2D"
}
texture = next(images[name] for name in names if name in images)
image = texture.read().image.convert("RGBA")
image.thumbnail((320, 200), Image.Resampling.LANCZOS)
result = io.BytesIO()
image.save(result, "PNG", optimize=True)
sys.stdout.buffer.write(result.getvalue())
