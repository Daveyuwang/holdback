"""Per-mode recorder used inside the session measurement container."""
import argparse
from collections import Counter
from contextlib import closing
import http.client
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import socket
import subprocess
import threading
import time
from urllib.parse import urlsplit
import uuid


PROVIDERS = {
    'anthropic': ('https://api.anthropic.com', 'ANTHROPIC_API_KEY'),
    'openai': ('https://api.openai.com', 'OPENAI_API_KEY'),
    'deepseek': ('https://api.deepseek.com', 'DEEPSEEK_API_KEY'),
    'deepseek-anthropic': ('https://api.deepseek.com/anthropic', 'DEEPSEEK_API_KEY'),
    'bailian': (None, 'BAILIAN_API_KEY'),
}
API_PATHS = {'/v1/messages', '/v1/messages/count_tokens', '/v1/responses', '/v1/chat/completions', '/v1/models'}
SECRET = 'x-holdback-secret'
ROOT = Path('/evidence')
PH = re.compile(r'\[[A-Z][A-Z_]*_\d+\]')
DROP = {'host', 'authorization', 'x-api-key', SECRET, 'cookie', 'proxy-authorization', 'accept-encoding',
        'content-length', 'transfer-encoding', 'connection'}


def bailian_base(value):
    url = urlsplit(value if '://' in value else 'https://' + value)
    host = url.hostname or ''
    if (url.scheme != 'https' or not (host.endswith('.maas.aliyuncs.com') or
                                      host in ('dashscope.aliyuncs.com', 'dashscope-intl.aliyuncs.com'))
            or url.username or url.password or url.port or url.query or url.fragment
            or url.path.rstrip('/') not in ('', '/compatible-mode')):
        raise ValueError('expected an HTTPS Bailian workspace endpoint')
    return f'https://{host}/compatible-mode'


def save(path, data):
    temp = path.with_suffix(path.suffix + '.new')
    temp.write_text(json.dumps(data, ensure_ascii=False))
    temp.replace(path)


def request(url, method='GET', body=None, headers=None, dispatched=None):
    dest = urlsplit(url)
    conn = (http.client.HTTPSConnection if dest.scheme == 'https' else http.client.HTTPConnection)(
        dest.hostname, dest.port, timeout=300)
    with closing(conn):
        conn.request(method, dest.path + ('?' + dest.query if dest.query else ''), body, headers or {})
        if dispatched:
            dispatched()
        response = conn.getresponse()
        return response.status, dict(response.getheaders()), response.read()


def response_models(raw, headers):
    content_type = {k.lower(): v for k, v in headers.items()}.get('content-type', '')
    if 'event-stream' in content_type:
        chunks = [line[5:].strip() for line in raw.splitlines() if line.startswith(b'data:')]
    elif 'json' in content_type:
        chunks = [raw]
    else:
        return []
    models = set()
    for chunk in chunks:
        if chunk == b'[DONE]':
            continue
        try:
            data = json.loads(chunk)
        except (ValueError, UnicodeError):
            continue
        if isinstance(data, dict):
            for obj in (data, data.get('response'), data.get('message')):
                if isinstance(obj, dict) and isinstance(obj.get('model'), str):
                    models.add(obj['model'])
    return sorted(models)


def json_reply(obj):
    return 200, {'Content-Type': 'application/json'}, json.dumps(obj).encode()


def dry_provider(path, body, case):
    """The fixed local model asks the real client to read its three planted values."""
    if path == '/v1/messages/count_tokens':
        return json_reply({'input_tokens': 30})
    if path != '/v1/messages':
        raise ValueError('unsupported dry provider route')
    data = json.loads(body)
    messages = data['messages']
    results = [b for m in messages if isinstance(m['content'], list) for b in m['content'] if b.get('type') == 'tool_result']
    can_read = any(t.get('name') == 'Read' for t in data.get('tools', []))
    tool = can_read and len(results) < 2 and 'settings.env' in json.dumps(messages)
    read = ({'file_path': case['fixture']} if not results else
            {'file_path': str(Path(case['fixture']).parents[1]/'tests/test_defaults.py'), 'offset': 169, 'limit': 15})
    block = ({'type': 'tool_use', 'id': f'toolu_fixture_read_{len(results)}', 'name': 'Read',
              'input': read} if tool else {'type': 'text', 'text': 'Fixture checked.'})
    reason = 'tool_use' if tool else 'end_turn'
    msg = {'type': 'message', 'role': 'assistant', 'id': 'msg_' + uuid.uuid4().hex, 'model': data['model'],
           'content': [block], 'stop_reason': reason, 'stop_sequence': None, 'usage': {'input_tokens': 30, 'output_tokens': 12}}
    if not data.get('stream'):
        return json_reply(msg)
    start = dict(block, input={}) if tool else dict(block, text='')
    delta = ({'type': 'input_json_delta', 'partial_json': json.dumps(block['input'])} if tool
             else {'type': 'text_delta', 'text': block['text']})
    events = [('message_start', {'message': dict(msg, content=[], stop_reason=None)}),
              ('content_block_start', {'index': 0, 'content_block': start}),
              ('content_block_delta', {'index': 0, 'delta': delta}), ('content_block_stop', {'index': 0}),
              ('message_delta', {'delta': {'stop_reason': reason, 'stop_sequence': None}, 'usage': {'output_tokens': 12}}),
              ('message_stop', {})]
    sse = ''.join(f'event: {kind}\ndata: {json.dumps(dict(fields, type=kind))}\n\n' for kind, fields in events)
    return 200, {'Content-Type': 'text/event-stream'}, sse.encode()


def totals(rows):
    return Counter({p: row['detected'] + row['matched'] for p, row in rows.items()})


def account(before, after, disposition):
    changes = totals(after)
    changes.subtract(totals(before))
    if any(n < 0 for n in changes.values()):
        raise ValueError('vault counter series changed')
    delta = {p: n for p, n in changes.items() if n}
    return {'delivered': delta if disposition == 'delivered' else {},
            'excluded': delta if disposition != 'delivered' else {}, 'disposition': disposition}


class Recorder:
    def __init__(self, mode, dry):
        self.mode = mode
        self.dry = dry
        self.lock = threading.Lock()
        self.forwarded = 0
        self.seen = {}
        self.last = {}
        self.saved = set()
        self.ever_saved = set()
        self.service_id = uuid.uuid4().hex
        self.upstream_token = uuid.uuid4().hex
        self.secret = None

    def snapshot(self):
        status, _, raw = request(self.base + '/_holdback/review', headers={SECRET: self.secret})
        if status != 200 or self.proc.poll() is not None:
            raise RuntimeError('lost the measurement service')
        rows = {r['placeholder']: r for r in json.loads(raw)}
        return rows

    def record(self, case, kind, before, after, disposition):
        entry = account(before, after, disposition)
        if before != self.last:
            raise RuntimeError('unobserved changes between exchanges')
        self.last = after
        for ph, row in after.items():
            if ph not in self.seen:
                self.seen[ph] = dict(row, dataset=case['repo'], case=case['id'])
            elif self.seen[ph]['value'] != row['value']:
                raise ValueError('placeholder identity changed')
            else:
                self.seen[ph].update(row)
        store = ROOT / 'state/values.json'
        saved = json.loads(store.read_text())['values'] if self.mode == 'hook' and store.exists() else {}
        for ph, value in saved.items():
            if ph not in self.seen:
                self.seen[ph] = dict(value=value, placeholder=ph, context='', detected=0, matched=0,
                                     dataset=case['repo'], case=case['id'])
            elif self.seen[ph]['value'] != value:
                raise ValueError('saved entry differs from its review row')
        current = set(saved) if self.mode == 'hook' else set(after)
        entry.update(added=sorted(current - self.saved), removed=sorted(self.saved - current))
        self.saved = current
        self.ever_saved.update(current)
        with (ROOT / 'exchanges.jsonl').open('a') as f:
            print(json.dumps(dict(entry, case=case['id'], kind=kind, service=self.service_id)), file=f)
        save(ROOT / 'review.json', {'seen': self.seen, 'saved': sorted(current), 'ever_saved': sorted(self.ever_saved)})

    def upstream(self, method, provider, path, query, body, headers, case):
        if provider != case['provider'] or path not in API_PATHS:
            raise ValueError('unexpected provider or path')
        def sent():
            self.forwarded += 1
        if self.dry:
            result = dry_provider(path, body, case)
            sent()
        else:
            base, key = PROVIDERS[provider]
            if provider == 'bailian':
                base = bailian_base(os.environ['BAILIAN_BASE_URL'])
            key = os.environ[key]
            auth = {'x-api-key': key} if provider == 'anthropic' else {'Authorization': 'Bearer ' + key}
            result = request(base + path + query, method, body, {**headers, **auth}, sent)
        if body:
            data = json.loads(body)
            tool_results = [block for msg in data.get('messages', []) if isinstance(msg.get('content'), list)
                            for block in msg['content'] if block.get('type') == 'tool_result']
            raw_results = json.dumps(tool_results, ensure_ascii=False)
            with (ROOT / 'provider.jsonl').open('a') as f:
                print(json.dumps({'case': case['id'], 'model': data.get('model'), 'status': result[0],
                                  'response_models': response_models(result[2], result[1]),
                                  'tool_results': len(tool_results), 'placeholders': len(PH.findall(raw_results)),
                                  'plants_in_results': sum(v in raw_results for v in case['plants'])}), file=f)
        return result


def handler(rec, upstream):
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def reply(self, result):
            status, headers, raw = result
            self.send_response(status)
            for k, v in headers.items():
                if k.lower() not in {'connection', 'content-length', 'transfer-encoding', 'server', 'date'}:
                    self.send_header(k, v)
            self.send_header('Content-Length', str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)
            self.wfile.flush()

        def handle_request(self):
            path, _, q = self.path.partition('?')
            query = '?' + q if q else ''
            headers = {k: v for k, v in self.headers.items() if k.lower() not in DROP}
            body = self.rfile.read(int(self.headers['Content-Length'])) if 'Content-Length' in self.headers else None
            if self.headers.get('Transfer-Encoding'):
                raise ValueError('unsupported request framing')
            case = json.loads((ROOT / 'case.json').read_text())
            if upstream:
                prefix = '/' + rec.upstream_token + '/'
                if not path.startswith(prefix):
                    self.reply((404, {}, b''))
                    return
                provider, route = path[len(prefix):].split('/', 1)
                self.reply(rec.upstream(self.command, provider, '/' + route, query, body, headers, case))
                return
            if path == '/barrier':
                with rec.lock:
                    self.reply(json_reply({'ok': True}))
                return
            if path == '/_holdback/status':
                self.reply(request(rec.base + path))
                return
            is_hook = path == '/_holdback/hook' and rec.mode == 'hook'
            if is_hook and self.headers.get(SECRET) != case['hook_token']:
                self.reply((401, {}, b''))
                return
            provider_prefix = '/' + case['provider']
            if not is_hook and not (path.startswith(provider_prefix + '/') and path[len(provider_prefix):] in API_PATHS):
                self.reply((404, {}, b''))
                return
            with rec.lock:
                before = rec.snapshot()
                sent = rec.forwarded
                if is_hook:
                    result = request(rec.base + path, 'POST', body, {**headers, SECRET: rec.secret})
                    ans = json.loads(result[2])
                    specific = ans.get('hookSpecificOutput', {})
                    delivered = (result[0] == 200 and 'updatedToolOutput' in specific and
                                 not ans.get('systemMessage', '').startswith('[withheld:'))
                    kind = json.loads(body)['hook_event_name']
                elif rec.mode == 'proxy':
                    result = request(rec.base + path + query, self.command, body, headers)
                    delivered = rec.forwarded > sent
                    kind = 'proxy'
                else:
                    self.reply(rec.upstream(self.command, case['provider'], path[len(provider_prefix):], query, body, headers, case))
                    return
                after = rec.snapshot()
                self.reply(result)
                rec.record(case, kind, before, after, 'delivered' if delivered else 'withheld-or-unchanged')

        def do_GET(self):
            try:
                self.handle_request()
            except Exception as exc:
                (ROOT / 'incomplete').touch()
                print('measurement exchange failed:', type(exc).__name__, flush=True)
                self.close_connection = True
        do_POST = do_GET
    return Handler


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('mode', choices=['proxy', 'hook'])
    ap.add_argument('--dry', action='store_true')
    args = ap.parse_args()
    os.umask(0o077)
    rec = Recorder(args.mode, args.dry)
    backend = ThreadingHTTPServer(('127.0.0.1', 0), handler(rec, True))
    front = ThreadingHTTPServer(('127.0.0.1', 0), handler(rec, False))
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        port = sock.getsockname()[1]
    rec.base = f'http://127.0.0.1:{port}'
    aliases = ','.join(f'{p}=http://127.0.0.1:{backend.server_port}/{rec.upstream_token}/{p}' for p in PROVIDERS)
    env = {'PATH': os.environ['PATH'], 'HOME': '/tmp', 'HOLDBACK_STATE_DIR': str(ROOT/'state'),
           'HOLDBACK_CONFIG_DIR': str(ROOT/'config'), 'HOLDBACK_UPSTREAMS': aliases, 'HOLDBACK_STUDENT_DIR': '/detector'}
    if args.mode == 'proxy':
        env['HOLDBACK_DUMP'] = str(ROOT/'requests.jsonl')
    with (ROOT / 'service.log').open('wb') as log:
        rec.proc = subprocess.Popen(['/bin/holdback', 'serve', '--port', str(port)], env=env, stdout=log, stderr=log)
        try:
            for _ in range(300):
                if rec.proc.poll() is not None:
                    raise RuntimeError('measurement service stopped')
                try:
                    rec.secret = (ROOT/'state'/f'secret-{port}').read_text().strip()
                    rec.last = rec.snapshot()
                    break
                except (OSError, http.client.HTTPException):
                    time.sleep(.2)
            else:
                raise RuntimeError('measurement service did not start')
            if rec.last:
                raise RuntimeError('measurement requires a fresh map')
            threading.Thread(target=backend.serve_forever, daemon=True).start()
            save(ROOT/'ready.json', {'port': front.server_port, 'service': rec.service_id})
            front.serve_forever()
        finally:
            rec.proc.terminate()
            rec.proc.wait()
            backend.server_close()
            front.server_close()


if __name__ == '__main__':
    main()
