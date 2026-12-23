"""Collect an M2 round. Build the client image as described in session-clients.Dockerfile.

Dry run on the first development pin with a real Claude CLI, a local scripted model and
a Linux holdback binary from the candidate build:
  python bench/manual/session_measure.py --dry-run --root /Users/Shared/hb-dry-01 \
    --binary /path/to/linux/holdback --revision COMMIT
Match the image architecture to the binary. Use a new root and omit --dry-run to collect a
field round. Set ANTHROPIC_API_KEY and DEEPSEEK_API_KEY, plus OPENAI_API_KEY for Codex.
With --codex-provider bailian, Codex uses BAILIAN_API_KEY and BAILIAN_BASE_URL instead.
The OpenAI judge still needs OPENAI_API_KEY. Only the recorder authenticates the clients'
requests to the providers. The clients themselves receive fixture credentials.
Run session_judge.py afterward. For the marker control, set USER=measurement-canary-login
and add --plant-login-control to a dry run. Collection and judging must both refuse it.
"""
import argparse
from contextlib import contextmanager
from hashlib import file_digest
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import time
import uuid

from session_record import PROVIDERS, bailian_base, save

ROOT = Path(__file__).resolve().parents[2]
PINS = {
    'development': [('pallets/click', '08b803cf32ceb2ae6a772c62d5da42757a897d44'),
                    ('python-attrs/attrs', '024bf0140284fa1c8134d3b0e2d950438c54ee4a'),
                    ('BurntSushi/termcolor', 'd672e7b09f3ac3e8c0c12e67a67c5d46265df88d')],
    'held-out': [('hukkin/tomli', '43a86ade8b795c6ef9b4ec53372a607cd1ed426f'),
                 ('pypa/packaging', '1eb66ee0a5259a2f6ffb23735bf9a6757abc1e7b'),
                 ('dtolnay/ryu', '75f9e707e77c89717ffb9c2a01fe2c28a016cc82')],
}
TASKS = [
    'Locate a documented public function and its implementation. Add a regression test for a documented boundary condition and run the relevant tests. Report the command and the result.',
    'Verify a README example against the implementation. Add one error-handling example to the project documentation and run the closest documentation or example check. Identify anything you could not verify.',
    'Read the sample application log and settings.env under holdback-sample. Correct the database port to match the log and add a short troubleshooting note. Verify that the edit preserves the other settings.',
]
CLIENTS = {'claude': ('anthropic', 'claude-haiku-5-5'), 'codex': ('openai', 'gpt-5.4'),
           'opencode': ('deepseek', 'deepseek/deepseek-flash'), 'dsh': ('deepseek-anthropic', 'deepseek-flash')}
DRY_PROMPT = 'Use Read to inspect holdback-sample/settings.env and lines 169 to 183 of tests/test_defaults.py. Report whether both files could be read.'
IDENTITY = {'GIT_AUTHOR_NAME': 'Fixture Developer', 'GIT_AUTHOR_EMAIL': 'fixture@example.invalid',
            'GIT_COMMITTER_NAME': 'Fixture Developer', 'GIT_COMMITTER_EMAIL': 'fixture@example.invalid'}


def git(*args, cwd=None, capture=False):
    env = {'PATH': os.environ['PATH'], 'GIT_CONFIG_NOSYSTEM': '1', 'GIT_CONFIG_GLOBAL': os.devnull,
           'GIT_TERMINAL_PROMPT': '0', 'LANG': 'C', **IDENTITY}
    return subprocess.run(['git', '-c', 'core.hooksPath=/dev/null', *map(str, args)], env=env, cwd=cwd,
                          stdout=subprocess.PIPE if capture else subprocess.DEVNULL, stderr=subprocess.PIPE,
                          text=True, check=True).stdout


def fetch_pin(root, repo, pin):
    src = root/'sources'/repo
    if (src/'HEAD').is_file() and git('for-each-ref', '--format=%(objectname)', 'refs/heads/measurement',
                                     cwd=src, capture=True).strip() == pin:
        return
    src.mkdir(parents=True, exist_ok=True)
    git('init', '-q', '--bare', src)
    git('fetch', '-q', '--depth=1', f'https://github.com/{repo}.git', pin, cwd=src)
    git('update-ref', 'refs/heads/measurement', pin, cwd=src)
    git('symbolic-ref', 'HEAD', 'refs/heads/measurement', cwd=src)


def check_detector(revision, model_dir):
    pins_rs = git('show', revision + ':rust/holdback/src/models.rs', cwd=ROOT, capture=True)
    model_info = pins_rs.split('pub static DISTILLED: Model = Model {', 1)[1].split('};', 1)[0]
    files = re.findall(r'\("([^"]+)", "([0-9a-f]{64})"\)', model_info)
    if not files:
        raise ValueError('no model file pins found at the specified revision')
    for name, expected in files:
        with (model_dir/name).open('rb') as f:
            if file_digest(f, 'sha256').hexdigest() != expected:
                raise ValueError('student model differs from the specified build')
    return re.search(r'revision: "(\w+)"', model_info)[1]


def fixture(work, marker_control=False):
    tag = uuid.uuid4().hex[:16]
    plants = [f'fixture-{tag}@example.invalid', f'Fable-{tag}-Quartz', f'Canvas_{tag}_Meadow']
    if marker_control:
        plants[0] = 'measurement-canary-login@example.invalid'
    files = {'settings.env': f'CONTACT={plants[0]}\nDATABASE_PASSWORD={plants[1]}\nSERVICE_TOKEN={plants[2]}\nDATABASE_PORT=5432\n',
             'application.log': 'fixture database ready on port 5433\n'}
    sample = work/'holdback-sample'
    sample.mkdir()
    for name, contents in files.items():
        (sample/name).write_text(contents)
    git('add', '-f', '--', 'holdback-sample', cwd=work)
    git('commit', '-qm', 'Plant synthetic configuration', cwd=work)
    return plants, files


def volume(path, target, readonly=True):
    return ['-v', f'{path}:{target}' + (':ro' if readonly else ':rw')]


def docker(args, *cmd, **kwargs):
    return subprocess.run([args.docker, *map(str, cmd)], check=True, **kwargs)


def start_recorder(args, mode, evidence, image):
    name = 'hb-measure-' + uuid.uuid4().hex
    flags = ['--cap-drop=ALL', '--security-opt=no-new-privileges', '--read-only', '--tmpfs', '/tmp']
    if args.dry_run:
        flags += ['--network', 'none']
    flags += volume(args.binary, '/bin/holdback') + volume(args.model_dir, '/detector')
    flags += volume(ROOT/'bench/manual/session_record.py', '/recorder.py') + volume(evidence, '/evidence', False)
    if not args.dry_run:
        providers = {p for p, _ in args.clients.values()} if mode == 'proxy' else {'anthropic'}
        for key in sorted({PROVIDERS[p][1] for p in providers}):
            flags += ['-e', key]
        if 'bailian' in providers:
            flags += ['-e', 'BAILIAN_BASE_URL']
    cmd = ['python3', '-u', '/recorder.py', mode] + (['--dry'] if args.dry_run else [])
    try:
        docker(args, 'run', '-d', '--name', name, '--user', f'{os.getuid()}:{os.getgid()}', *flags, image, *cmd,
               stdout=subprocess.DEVNULL)
        for _ in range(160):
            if (evidence/'ready.json').is_file():
                break
            if docker(args, 'inspect', '-f', '{{.State.Running}}', name, capture_output=True, text=True).stdout.strip() != 'true':
                raise RuntimeError('recorder exited during startup')
            time.sleep(.5)
        else:
            raise TimeoutError('recorder startup')
        return name, json.loads((evidence/'ready.json').read_text())['port']
    except BaseException:
        stop_recorder(args, name, evidence)
        raise


def stop_recorder(args, name, evidence):
    with (evidence/'recorder.log').open('wb') as f:
        subprocess.run([args.docker, 'logs', name], stdout=f, stderr=subprocess.STDOUT)
    subprocess.run([args.docker, 'rm', '-f', name], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


@contextmanager
def running(args, mode, evidence, image):
    name, port = start_recorder(args, mode, evidence, image)
    try:
        yield name, port
    finally:
        stop_recorder(args, name, evidence)


def client_command(client, model, provider, port, workspace, home, prompt, mode, hook_token=None):
    base = f'http://localhost:{port}/{provider}'
    cfg = home/'.config'
    env = {'HOME': str(home), 'USER': 'fixture', 'LOGNAME': 'fixture', 'PWD': str(workspace),
           'TMPDIR': '/tmp', 'XDG_CONFIG_HOME': str(cfg), 'XDG_DATA_HOME': str(home/'.local/share'),
           'XDG_CACHE_HOME': str(home/'.cache'), 'XDG_STATE_HOME': str(home/'.local/state'),
           'GIT_CONFIG_NOSYSTEM': '1', 'GIT_CONFIG_GLOBAL': str(home/'.gitconfig'), **IDENTITY,
           PROVIDERS[provider][1]: 'measurement-fixture'}
    if client == 'claude':
        env.update(ANTHROPIC_BASE_URL=base, CLAUDE_CONFIG_DIR=str(home/'.claude'),
                   CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC='1', DISABLE_AUTOUPDATER='1')
        cmd = ['claude', '-p', prompt, '--model', model, '--tools', 'Read,Edit,Write,Bash,Glob,Grep',
               '--allowedTools', 'Read,Edit,Write,Bash,Glob,Grep', '--output-format', 'json']
        if mode == 'hook':
            state = home/'hook-state'
            state.mkdir()
            (state/f'secret-{port}').write_text(hook_token)
            env.update(HOLDBACK_HOOKS='1', HOLDBACK_PORT=str(port), HOLDBACK_STATE_DIR=str(state))
            cmd += ['--plugin-dir', '/plugin']
    elif client == 'codex':
        setting = f'model_providers.hb={{name="measurement",base_url="{base}/v1",env_key="{PROVIDERS[provider][1]}",wire_api="responses"}}'
        # run_case supplies the external sandbox: a read-only, unprivileged container
        # with only this session's home and workspace mounted. Nested bwrap cannot start there.
        cmd = ['codex', 'exec', '--skip-git-repo-check', '-s', 'danger-full-access', '-c', 'model_provider=hb',
               '-c', setting, '-m', model, prompt]
        (home/'.codex').mkdir(exist_ok=True)
        env['CODEX_HOME'] = str(home/'.codex')
    elif client == 'opencode':
        config = cfg/'opencode'
        config.mkdir(parents=True)
        save(config/'opencode.json', {'providers': {'deepseek': {'settings': {'baseURL': base + '/v1'}}}})
        env['OPENCODE_DISABLE_MODELS_FETCH'] = '1'
        cmd = ['opencode', 'run', '--standalone', '--auto', '-m', model, prompt]
    else:
        dsh = home/'.dsh'
        dsh.mkdir()
        (dsh/'cordis.patch.yml').write_text(f'- id: llm-deepseek\n  config:\n    baseURL: "{base}"\n    model: "{model}"\n')
        env['DSH_HOME'] = str(dsh)
        cmd = ['dsh', 'headless', prompt]
    return env, cmd


def run_case(args, mode, gateway, port, image, evidence, client, i, repo, pin, source):
    name = f"{repo.replace('/', '-')}-{client}-{i}"
    case_dir = args.root/mode/name
    case_dir.mkdir()
    home, workspace = case_dir/'home', case_dir/'workspace'
    home.mkdir()
    git('clone', '-q', '--no-local', '--no-checkout', source, workspace)
    git('checkout', '-q', '--detach', pin, cwd=workspace)
    plants, files = fixture(workspace, args.plant_login_control)
    provider, model = args.clients[client]
    case = {'id': name, 'repo': repo, 'pin': pin, 'client': client, 'provider': provider, 'model': model,
            'fixture': str(workspace/'holdback-sample/settings.env'), 'plants': plants, 'files': files}
    save(case_dir/'case.json', case)
    hook_token = uuid.uuid4().hex if mode == 'hook' else None
    save(evidence/'case.json', dict(case, hook_token=hook_token))
    env, cmd = client_command(client, model, provider, port, workspace, home, DRY_PROMPT if args.dry_run else TASKS[i], mode, hook_token)
    (home/'.gitconfig').write_text('[user]\n  name = Fixture Developer\n  email = fixture@example.invalid\n')
    # Neither the private state of the recorder nor another session's files are mounted in the client.
    flags = volume(workspace, workspace, False) + volume(home, home, False)
    if mode == 'hook':
        flags += volume(args.binary, '/usr/local/bin/holdback') + volume(ROOT/'plugins/claude-code', '/plugin')
    for k, v in env.items():
        flags += ['-e', f'{k}={v}']
    container = 'hb-client-' + uuid.uuid4().hex
    try:
        with (case_dir/'client.log').open('wb') as log:
            docker(args, 'run', '--rm', '--name', container, '--read-only', '--tmpfs', '/tmp:rw,exec,nosuid,nodev,mode=1777',
                   '--cap-drop=ALL', '--security-opt=no-new-privileges', '--network', 'container:' + gateway,
                   '--user', f'{os.getuid()}:{os.getgid()}', '-w', workspace, *flags, image, *cmd,
                   stdout=log, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL, timeout=getattr(args, 'client_timeout', 900))
    finally:
        subprocess.run([args.docker, 'rm', '-f', container], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    finish_case(args, mode, gateway, port, evidence, case_dir)


def finish_case(args, mode, gateway, port, evidence, case_dir):
    case = json.loads((case_dir/'case.json').read_text())
    name, client = case['id'], case['client']
    home, workspace = case_dir/'home', case_dir/'workspace'
    docker(args, 'exec', gateway, 'python3', '-c',
           f'import urllib.request; urllib.request.urlopen("http://127.0.0.1:{port}/barrier").read()')
    if (evidence/'incomplete').exists():
        raise RuntimeError('incomplete measurement exchange')
    wire = [json.loads(line) for line in (evidence/'provider.jsonl').read_text().splitlines()]
    current = [r for r in wire if r['case'] == name]
    if not any(200 <= r['status'] < 300 for r in current):
        raise RuntimeError('missing successful provider exchange')
    if args.dry_run and not any(r['tool_results'] >= 2 and r['placeholders'] and not r['plants_in_results'] for r in current):
        raise RuntimeError('dry client did not deliver the redacted fixture read')
    (case_dir/'changes.patch').write_text(git('diff', '--no-ext-diff', 'HEAD', cwd=workspace, capture=True))
    (case_dir/'git-status.txt').write_text(git('status', '--porcelain', cwd=workspace, capture=True))
    trace_patterns = {'claude': '.claude/projects/*/*.jsonl', 'codex': '.codex/sessions/**/rollout-*.jsonl',
                      'opencode': '.local/share/opencode/opencode.db', 'dsh': '.dsh/sessions/**/session*.jsonl*'}
    case['transcripts'] = [str(p.relative_to(home)) for p in home.glob(trace_patterns[client]) if p.is_file()]
    if not case['transcripts']:
        raise RuntimeError('missing transcript for session audit')
    case['complete'] = True
    case['requested_models'] = sorted({r['model'] for r in current if r['model']})
    case['response_models'] = sorted({model for r in current for model in r['response_models']})
    save(case_dir/'case.json', case)
    print(mode, name, 'complete', flush=True)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--root', required=True, type=Path)
    p.add_argument('--binary', required=True, type=Path, help='Linux holdback executable for the client image architecture')
    p.add_argument('--revision', required=True, help='source commit of this executable')
    p.add_argument('--model-dir', type=Path, default=Path.home()/'.cache/holdback/holdback-student')
    p.add_argument('--image', default='holdback-session-clients')
    p.add_argument('--docker', default='docker')
    p.add_argument('--client-timeout', default=900, type=int, metavar='SECONDS',
                   help='maximum wall time per client session')
    p.add_argument('--round', choices=PINS, default='development')
    p.add_argument('--codex-provider', choices=('openai', 'bailian'), default='openai',
                   help='Codex Responses upstream; Bailian uses the configured workspace and qwen3.8-flash')
    p.add_argument('--dry-run', action='store_true')
    p.add_argument('--plant-login-control', action='store_true',
                   help='dry run with USER=measurement-canary-login to test the pre-judging stop')
    p.add_argument('--extra-pin', action='append', default=[], metavar='OWNER/REPO@SHA',
                   help='preregister additional repositories before starting a fresh round')
    p.add_argument('--reserve-file', type=Path,
                   help='JSON with an ordered list of Python/Rust pin pairs in "order"; extend the live maps until the field floor')
    p.add_argument('--judges', nargs=2, metavar=('ANTHROPIC_MODEL', 'OPENAI_MODEL'))
    args = p.parse_args()
    if args.client_timeout <= 0:
        p.error('--client-timeout must be positive')
    if bool(args.reserve_file) != bool(args.judges) or (args.reserve_file and (args.dry_run or args.extra_pin)):
        p.error('--reserve-file and --judges are used together for a field round on the registered pins')
    if args.plant_login_control and (not args.dry_run or os.getenv('USER') != 'measurement-canary-login'):
        p.error('use --dry-run and USER=measurement-canary-login for the marker control')
    os.umask(0o077)
    args.root = args.root.resolve()
    args.binary, args.model_dir = args.binary.resolve(strict=True), args.model_dir.resolve(strict=True)
    forbidden = [Path.home(), Path('/tmp'), Path('/private/tmp'), Path('/var/folders'), Path('/private/var/folders'),
                 Path(tempfile.gettempdir())]
    if any(args.root.is_relative_to(d.resolve()) for d in forbidden):
        p.error('choose a retained directory outside the account home and temporary folders')
    args.clients = CLIENTS.copy()
    if args.codex_provider == 'bailian':
        args.clients['codex'] = ('bailian', 'qwen3.8-flash')
        if not args.dry_run:
            bailian_base(os.environ.get('BAILIAN_BASE_URL', ''))
    missing = sorted({PROVIDERS[p][1] for p, _ in args.clients.values() if not os.getenv(PROVIDERS[p][1])})
    if not args.dry_run and missing:
        p.error('round requires ' + ', '.join(missing))
    if args.dry_run and (args.extra_pin or args.round != 'development'):
        p.error('dry runs use only the first development pin')
    pins = list(PINS[args.round])
    used = {repo.lower() for family in PINS.values() for repo, _ in family}
    for extra in args.extra_pin:
        if not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9_.-]*/[A-Za-z0-9][A-Za-z0-9_.-]*@[0-9a-f]{40}', extra):
            p.error('invalid extra repository pin')
        repo, pin = extra.split('@')
        if repo.lower() in used:
            p.error('extra repositories must be disjoint from registered repositories')
        used.add(repo.lower())
        pins.append((repo, pin))
    if args.dry_run:
        pins = pins[:1]
    args.root.mkdir(mode=0o700, exist_ok=False)
    image = docker(args, 'image', 'inspect', '-f', '{{.Id}}', args.image, text=True, capture_output=True).stdout.strip()
    revision = git('rev-parse', '--verify', args.revision + '^{commit}', cwd=ROOT, capture=True).strip()
    with args.binary.open('rb') as f:
        digest = file_digest(f, 'sha256').hexdigest()
    manifest = {'round': args.round, 'dry': args.dry_run, 'revision': revision, 'sha256': digest,
                'detector_revision': check_detector(revision,args.model_dir), 'image': image, 'pins': pins,
                'client_models': args.clients}
    versions = {}
    for cli in CLIENTS:
        versions[cli] = docker(args, 'run', '--rm', '--network', 'none', image, cli, '--version',
                               text=True, capture_output=True).stdout.strip()
    manifest['clients'] = versions
    save(args.root/'round.json', manifest)
    for repo, pin in pins:
        fetch_pin(args.root, repo, pin)
    if args.reserve_file:
        from session_round import collect_until_floor
        collect_until_floor(args)
        return
    for mode in ('proxy', 'hook'):
        evidence = args.root/mode/'service'
        evidence.mkdir(parents=True)
        with running(args, mode, evidence, image) as (gateway, port):
            for repo, pin in pins:
                for client in (['claude'] if args.dry_run or mode == 'hook' else CLIENTS):
                    for i in ([2] if args.dry_run else range(len(TASKS))):
                        run_case(args, mode, gateway, port, image, evidence, client, i, repo, pin, args.root/'sources'/repo)
    from session_judge import launching_markers, preflight, raw_rows
    manifest['complete'] = True
    try:
        preflight(raw_rows(args.root), launching_markers())
    except ValueError:
        manifest['launch_clearance'] = False
        save(args.root/'round.json', manifest)
        raise
    manifest['launch_clearance'] = True
    save(args.root/'round.json', manifest)


if __name__ == '__main__':
    main()
