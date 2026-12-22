"""Simulate an abrupt exit, resume, cancellation and a second restart in an isolated profile."""
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile

root = Path(__file__).resolve().parents[2]
cli, desktop, harness = [Path(path).resolve(strict=True) for path in sys.argv[1:]]
with tempfile.TemporaryDirectory() as tmp:
    base = Path(tmp).resolve()
    env = dict(os.environ, PARA_PI_CONFIG_DIR=str(base / 'config'), RPI_CODING_AGENT_DIR=str(base / 'agent'),
               PARA_PI_DATA_DIR=str(base / 'node'), WORKER_DESKTOP=str(desktop))
    subprocess.run([sys.executable, root / 'examples/work-plugin-workers/build.py', base], check=True, env=env)
    with tarfile.open(base / 'monitor.tar') as source:
        files = {item.name: source.extractfile(item).read() for item in source}
    plugin = json.loads(files['plugin.json'])
    component = json.loads(files['panels/component.json'])
    component['actions'] = {op: {'capability': 'desktop.jobs.' + op, 'localOnly': True}
                            for op in ['create', 'list', 'get', 'cancel', 'resume', 'pause', 'subscribe', 'retry', 'archive', 'delete']}
    plugin['background']['permissions'] = ['background.run']
    files['plugin.json'] = json.dumps(plugin).encode()
    files['panels/component.json'] = json.dumps(component).encode()
    files['background/main.js'] = b'''work.on('job', ({input,checkpoint,attempt,step}) => {
        if (attempt === 4 && !step && checkpoint) throw Error('Retry retained stale checkpoint')
        if (attempt > 1 && attempt < 4 && !step && !checkpoint) throw Error('Missing checkpoint')
        const n = (checkpoint || 0) + 1
        return n === input ? {result:n} : {checkpoint:n}
    })'''
    with tarfile.open(base / 'job.tar', 'x', format=tarfile.USTAR_FORMAT) as archive:
        for name, data in files.items():
            header = tarfile.TarInfo(name)
            header.size = len(data)
            archive.addfile(header, io.BytesIO(data))
    args = [cli, 'install', base / 'job.tar', '--grant-background', 'background.run']
    for grant in component['actions'].values():
        args.extend(['--grant-panel', grant['capability']])
    subprocess.run(args, env=env, cwd=base, check=True)
    subprocess.run(["git", "init", "-q"], env=env, cwd=base, check=True)
    for phase, code in [('interrupt', 73), ('recover', 0), ('reopen', 0)]:
        result = subprocess.run([harness, 'data::plugin_sessions::persistent::tests::live_worker_recovery',
                                 '--exact', '--ignored', '--nocapture'], cwd=base,
                                env=dict(env, WORKER_PHASE=phase), timeout=30, stdout=subprocess.PIPE, text=True)
        print(result.stdout)
        assert result.returncode == code and (code == 73 or '1 passed' in result.stdout), phase
    print('Checkpoint recovery, cancellation and deduplication passed across three process lifetimes')
