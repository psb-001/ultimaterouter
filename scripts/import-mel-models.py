"""Import public model metadata from a local Mel macOS 0.1.96 app. No account data."""
import json
import mmap
import re
import struct
import sys
from pathlib import Path

makers = ['Anthropic', 'OpenAI', 'Google', 'Groq', 'DeepSeek', 'Moonshot', 'Z.ai',
          'xAI', 'MiniMax', 'Alibaba', 'NVIDIA', 'Xiaomi', 'Fireworks', 'Meta']
record = struct.Struct('<QQQQddIfffB7x')
with (Path(sys.argv[1]) / 'Contents/MacOS/mel').open('rb') as f:
    data = mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ)
    magic, count = struct.unpack_from('>II', data)
    if magic != 0xcafebabe or count > 10:
        raise ValueError('Expected a universal Mach-O')
    start = next(offset for cpu, _, offset, _, _ in (struct.unpack_from('>IIIII', data, 8+20*i) for i in range(count)) if cpu == 0x100000c)
    base = start - 0x100000000
    anchor = data.rfind(b'claude-5-sonnetclaude 5 sonnet', start)
    pos = data.find(struct.pack('<QQ', anchor-base, len('claude-5-sonnet')), start)
    if anchor < 0 or pos < 0:
        raise ValueError('Mel catalog layout changed')
    catalog = {}
    while True:
        a, n, b, m, _, _, ctx, _, _, _, maker = record.unpack_from(data, pos)
        if not n or m > 128:
            break
        if not (n <= 128 and 0 < m <= 128 and 1024 <= ctx <= 10000000):
            raise ValueError('Invalid model metadata')
        model = data[base+a:base+a+n].decode()
        label = data[base+b:base+b+m].decode()
        if not re.fullmatch(r'[a-zA-Z0-9._/-]+', model) or model in catalog or not label.isprintable():
            raise ValueError('Unexpected or duplicate Mel model ID')
        catalog[model] = [makers[maker], label, ctx]
        pos += record.size
if len(catalog) != 182:
    raise ValueError('Review changed catalog before importing')
path = Path(__file__).resolve().parents[1] / 'crates/ur-providers/data/mel-models.json'
path.write_text('{\n' + ',\n'.join('  ' + json.dumps(k) + ': ' + json.dumps(v) for k,v in catalog.items()) + '\n}\n')
