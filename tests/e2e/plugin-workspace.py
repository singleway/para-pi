"""Install the example into a disposable registry and exercise its actual two WebKit panels."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile

root = Path(__file__).resolve().parents[2]
cli = Path(sys.argv[1]).resolve(strict=True)
with tempfile.TemporaryDirectory() as temporary:
    base = Path(temporary).resolve()
    env = dict(os.environ, PARA_PI_CONFIG_DIR=str(base / 'config'),
               PARA_PI_DATA_DIR=str(base / 'data'), RPI_CODING_AGENT_DIR=str(base / 'agent'))
    archive = base / 'workspace.tar'
    subprocess.run([sys.executable, root / 'examples/work-plugin-workspace/build.py', archive], check=True)
    args = [cli, 'install', archive]
    for grant in ['state.get', 'state.set', 'config.get', 'events.git', 'events.unsubscribe']:
        args.extend(['--grant-panel', 'desktop.' + grant])
    subprocess.run(args, check=True, env=env, cwd=base)
    bundle, = (base / 'config/gpui-plugin-inspectors').glob('*.json')
    bridge = root / 'apps/work-desktop/src/plugins'
    subprocess.run(['xcrun', 'clang', '-fobjc-arc', '-I', bridge,
                    root / 'tests/e2e/verify-workspace-panels.m', '-framework', 'AppKit',
                    '-framework', 'WebKit', '-o', base / 'verify'], check=True)
    subprocess.run([base / 'verify', bridge / 'panel_bridge.js', bundle], check=True, env=env, timeout=20)
