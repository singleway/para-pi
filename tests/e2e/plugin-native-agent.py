"""Drive real native hooks and optional live tools using only a loopback provider."""
import argparse
import json
import os
from pathlib import Path
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from queue import Queue
import subprocess
import tempfile
import threading
import time
import uuid

TOOL = 'work_text_count'


class Provider(BaseHTTPRequestHandler):
    def do_POST(self):
        data = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        self.server.requests.append(data)
        delta = {'role': 'assistant', 'content': 'complete'}
        reason = 'stop'
        if self.server.invoke and len(self.server.requests) == 1:
            delta = {'role': 'assistant', 'tool_calls': [{
                'index': 0, 'id': 'call_1', 'type': 'function',
                'function': {'name': TOOL, 'arguments': json.dumps({'text': '你好abc'})},
            }]}
            reason = 'tool_calls'

        def chunk(part, end):
            return 'data: ' + json.dumps({
                'id': 'fixture', 'object': 'chat.completion.chunk', 'model': 'local',
                'choices': [{'index': 0, 'delta': part, 'finish_reason': end}],
            }) + '\n\n'

        body = (chunk(delta, None) + chunk({}, reason) + 'data: [DONE]\n\n').encode()
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def exercise(proc, live, catalog=False):
    output = Queue()
    events = []

    def collect():
        for line in proc.stdout:
            output.put(json.loads(line))
        output.put(None)

    threading.Thread(target=collect, daemon=True).start()
    ready = output.get(timeout=12)
    assert ready['type'] == 'ready'
    if live and not catalog:
        assert ready.get('sessionToolsVersion') == 1

    def command(kind, *, success=True, **args):
        key = str(uuid.uuid4())
        proc.stdin.write(json.dumps(dict(type=kind, id=key, **args)) + '\n')
        proc.stdin.flush()
        deadline = time.monotonic() + 12
        settled = kind not in ('prompt', 'compact')
        reply = None
        while not settled or reply is None:
            msg = output.get(timeout=max(0, deadline - time.monotonic()))
            assert msg is not None, 'native host exited'
            if msg.get('id') == key:
                assert msg['success'] == success, msg
                reply = msg
            elif msg['type'] == 'agent_settled':
                events.append(msg)
                settled = True
            else:
                assert msg['type'] != 'ui_dialog', 'unexpected permission prompt'
        return reply.get('data')

    def schema(limit):
        deadline = time.monotonic() + 5
        while True:
            if live:
                if catalog:
                    items = [item for item in command('get_available_tools', includeMetadata=True,
                             liveOnly=True, includeSchemas=True)['catalog'] if item['name'] == TOOL]
                    if items:
                        assert items[0]['active'] and items[0]['source'] == 'live'
                else:
                    items = command('list_session_tools', names=[TOOL])['tools']
                if not items and limit is None:
                    return None
                if items and items[0]['parameters']['properties']['text']['maxLength'] == limit:
                    return limit if catalog else items[0]['schemaId']
            else:
                assert TOOL not in command('get_available_tools')['tools']
                return None
            assert time.monotonic() < deadline, (limit, items)
            time.sleep(0.03)

    def invoke(version, text, success=True):
        return command('call_session_tool', callId=str(uuid.uuid4()), name=TOOL,
                       schemaId=version, arguments={'text': text}, success=success)

    first = schema(256)
    if live and not catalog:
        assert invoke(first, 'Rust中文')['text'] == '6'
    command('prompt', message='first fixture request')
    second = schema(32)
    if live and not catalog:
        assert first != second
        invoke(first, 'stale', False)
        assert invoke(second, 'x' * 33)['isError']
        assert invoke(second, 'ok')['text'] == '2'
    command('prompt', message='second fixture request')
    schema(None)
    if live and not catalog:
        invoke(second, 'retired', False)
    command('prompt', message='third fixture request')
    command('compact')
    command('stop')
    assert proc.wait(timeout=12) == 0
    return events[-1]['outcome']


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('runtime', 'hooks', 'live'):
        parser.add_argument(name, type=lambda s: Path(s).resolve(strict=True))
    parser.add_argument('--legacy', action='store_true')
    parser.add_argument('--restricted', action='store_true')
    parser.add_argument('--catalog', action='store_true', help='verify via native tool metadata without the optional panel RPC')
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(('127.0.0.1', 0), Provider) as server:
        root = Path(tmp).resolve()
        agent = root / 'agent'
        agent.mkdir()
        server.requests = []
        server.invoke = not (args.legacy or args.restricted)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        provider = {'api': 'openai-completions', 'baseUrl': f'http://127.0.0.1:{server.server_port}/v1',
                    'apiKey': 'offline-fixture', 'models': [{'id': 'local', 'name': 'local'}]}
        (agent / 'models.json').write_text(json.dumps({'providers': {'fixture': provider}}))
        env = dict(PATH=os.environ['PATH'], HOME=str(root), TMPDIR=str(root),
                   RPI_CODING_AGENT_DIR=str(agent), PARAPI_EXAMPLE_TRACE='1')
        tools = 'read' if args.restricted else 'read,' + TOOL
        command = [args.runtime, '--mode', 'rpc', '--no-session', '--no-context-files', '--no-skills',
                   '--no-prompt-templates', '--local-only', '--extension', args.hooks, '--extension', args.live,
                   '--tools', tools, '--provider', 'fixture', '--model', 'local']
        log = root / 'events.log'
        with log.open('w') as trace, subprocess.Popen(command, cwd=root, env=env, text=True,
                stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=trace) as proc:
            try:
                result = exercise(proc, server.invoke, args.catalog)
            finally:
                if proc.poll() is None:
                    proc.kill()
                server.shutdown()
        lines = log.read_text()
        assert ('Live tools unavailable' in lines) == args.legacy, lines
        assert 'refresh failed' not in lines, lines
        observed = [line for line in lines.splitlines() if line.startswith('review:')]
        for name in ('Started', 'BeforeRequest', 'AfterResponse', 'TurnFinished', 'Settled', 'BeforeCompact', 'Closing'):
            assert any(line.startswith('review: ' + name) for line in observed), (name, observed)
        assert ('review: Compacted' in observed) == (result == 'compacted'), (result, observed)
        assert not any('offline-fixture' in s or 'fixture request' in s for s in observed)
        first = server.requests[0]
        assert 'Use short paragraphs.' in str(first['messages'])
        if server.invoke:
            message = server.requests[1]['messages'][-1]
            assert message['role'] == 'tool' and message['content'] == '5', message
            assert any('ToolFinished' in s and TOOL in s for s in observed), observed
        limits = []
        for request in server.requests[:4 if server.invoke else 3]:
            tools = [x['function'] for x in request.get('tools', []) if x['function']['name'] == TOOL]
            limits.append(tools[0]['parameters']['properties']['text']['maxLength'] if tools else None)
        assert limits == ([256, 256, 32, None] if server.invoke else [None] * 3), limits
        print('PASS native lifecycle, model and tool limits', limits, 'compaction', result)


if __name__ == '__main__':
    main()
