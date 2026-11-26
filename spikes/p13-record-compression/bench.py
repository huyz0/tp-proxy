"""Compression ratio and speed of capture-record bodies (ADR 0036).

Synthetic write bodies: JSON with vectors as 7-digit decimals (Gaussian,
like normalised embeddings) and a few attributes. Kafka compresses one
batch per partition, so each case joins several bodies. One CPU, the zstd,
lz4 and zlib C libraries:

    pip install zstandard lz4 && python3 -I bench.py
"""
import json, random, time, zlib

import lz4.frame
import zstandard

random.seed(1)


def body(rows, dim, attrs=True):
    out = []
    for i in range(rows):
        row = {"id": f"doc-{i:08d}"}
        if dim:
            row["vector"] = [round(random.gauss(0, 0.1), 7) for _ in range(dim)]
        if attrs:
            row.update({"title": f"Order {i} for customer {random.randint(1, 5000)}",
                        "status": random.choice(["open", "shipped", "cancelled"]),
                        "amount": round(random.uniform(1, 999), 2)})
        out.append(row)
    return json.dumps({"upsert_rows": out, "distance_metric": "cosine_distance"},
                      separators=(",", ":")).encode()


CASES = {
    "one 1,536-d row, alone": body(1, 1536),
    "40 one-row 1,536-d writes": b"".join(body(1, 1536) for _ in range(40)),
    "500 writes of 1 KiB": b"".join(body(3, 16) for _ in range(500)),
    "one 1 KiB write, alone": body(3, 16),
    "500 rows, attributes only": body(500, 0),
}
CODECS = {
    "zstd 1": lambda x: zstandard.ZstdCompressor(level=1).compress(x),
    "zstd 3": lambda x: zstandard.ZstdCompressor(level=3).compress(x),
    "lz4": lambda x: lz4.frame.compress(x),
    "gzip 6": lambda x: zlib.compress(x, 6),
}
print("| Body | " + " | ".join(CODECS) + " |")
print("|---|" + "---|" * len(CODECS))
for name, b in CASES.items():
    cells = []
    for f in CODECS.values():
        n = max(1, 2_000_000 // len(b))
        t = time.perf_counter()
        for _ in range(n):
            c = f(b)
        dt = (time.perf_counter() - t) / n
        cells.append(f"{len(b) / len(c):.1f}× at {len(b) / dt / 1e6:.0f} MB/s")
    print(f"| {name} | " + " | ".join(cells) + " |")
