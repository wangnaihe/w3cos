"""Protocol unit tests; the actual desktop receipt requires a display."""
import importlib.util
import pathlib
import struct
import tempfile
import unittest
import zlib

PATH = pathlib.Path(__file__).resolve().parents[2] / "tools/perf-minimal-app/run.py"
spec = importlib.util.spec_from_file_location("minimal_app_perf", PATH)
bench = importlib.util.module_from_spec(spec)
spec.loader.exec_module(bench)


def chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))


def write_png(path, colors):
    # One unfiltered RGBA8 row. Each input triple becomes an opaque pixel.
    payload = b"\x00" + b"".join(bytes((*color, 255)) for color in colors)
    path.write_bytes(b"\x89PNG\r\n\x1a\n"
                     + chunk(b"IHDR", struct.pack(">2I5B", len(colors), 1, 8, 6, 0, 0, 0))
                     + chunk(b"IDAT", zlib.compress(payload)) + chunk(b"IEND", b""))


class MinimalAppTests(unittest.TestCase):
    def test_raster_requires_fixture_colors(self):
        with tempfile.TemporaryDirectory() as directory:
            image = pathlib.Path(directory) / "frame.png"
            write_png(image, bench.EXPECTED_COLORS)
            result = bench.audit_png(image)
            self.assertEqual(result["width"], 3)
            self.assertTrue(result["expected_colors_verified"])
            write_png(image, [(0, 0, 0)] * 3)
            with self.assertRaisesRegex(ValueError, "lacked Hello fixture colors"):
                bench.audit_png(image)

    def test_malformed_image_is_not_evidence(self):
        with tempfile.TemporaryDirectory() as directory:
            image = pathlib.Path(directory) / "bad.png"
            image.write_bytes(b"not a PNG")
            with self.assertRaisesRegex(ValueError, "invalid PNG"):
                bench.audit_png(image)


if __name__ == "__main__":
    unittest.main()
