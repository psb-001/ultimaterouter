"""Generate offline numeric limits from a downloaded https://models.dev/api.json snapshot."""
import json
import sys
from pathlib import Path

root = Path(__file__).resolve().parents[1]
data = json.loads(Path(sys.argv[1]).read_text())
providers = json.loads((root / 'crates/ur-providers/data/providers_catalog.json').read_text())
aliases = {'gemini': 'google', 'github': 'github-copilot', 'opencode-zen': 'opencode'}
limits = {}
for spec in providers:
    key = spec['id']
    models = data.get(aliases.get(key, key), {}).get('models', {})
    for name, model in models.items():
        values = [model.get('limit', {}).get(k) for k in ('context', 'input', 'output')]
        values = [v if type(v) is int and v > 0 else None for v in values]
        if any(values):
            limits[f'{key}/{name}'] = values
(root / 'crates/ur-desktop/src/model-limits.json').write_text(json.dumps(limits, sort_keys=True, separators=(',', ':')) + '\n')
