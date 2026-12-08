"""Extend a field round on its original live collectors. Start one with session_measure.py
--reserve-file FILE --judges ANTHROPIC_MODEL OPENAI_MODEL. The CLI here continues the
same private root after a pause. Only sample counts determine whether to add the next pair.
For a development round approved for independent extension, the reserve file can set
"independent_after" to the number of shared pins. A mode stops only on actual verdicts.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import fcntl
from hashlib import file_digest
import json
import os
from pathlib import Path
import re
import time

from session_judge import MIN_NON_PLANTED, judge, launching_markers, preflight, public_files, raw_rows, read_mode
from session_measure import CLIENTS, PINS, TASKS, check_detector, docker, fetch_pin, run_case, start_recorder, stop_recorder
from session_record import save


def read(path):
    return json.loads(path.read_text())


def registered(root, path, manifest):
    order = read(path)['order']
    used = {repo.lower() for pins in PINS.values() for repo, _ in pins}
    if len(order) % 2:
        raise ValueError('reserve requires ordered pairs of public repositories')
    for repo, pin in order:
        if (repo.lower() in used or not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9_.-]*/[A-Za-z0-9][A-Za-z0-9_.-]*', repo)
                or not re.fullmatch('[0-9a-f]{40}', pin)):
            raise ValueError('invalid or overlapping reserve pin')
        used.add(repo.lower())
    frozen = root/'reserve.json'
    previous = read(frozen) if frozen.exists() else []
    if order[:len(previous)] != previous:
        raise ValueError('existing reserve pins or their order changed')
    all_pins = [list(pin) for pin in PINS[manifest['round']]] + [list(pin) for pin in order]
    if manifest['pins'] != all_pins[:len(manifest['pins'])]:
        raise ValueError('manifest does not match the registered schedule')
    save(frozen, order)
    return all_pins


def gateways(args, manifest):
    path = args.root/'collectors.json'
    refs = read(path) if path.exists() else {}
    for mode in ('proxy', 'hook'):
        evidence = args.root/mode/'service'
        if mode not in refs:
            if evidence.exists() and any(evidence.iterdir()):
                raise ValueError('existing evidence has no registered live collector')
            evidence.mkdir(parents=True, exist_ok=True)
            name, port = start_recorder(args, mode, evidence, manifest['image'])
            refs[mode] = dict(container=name, port=port, service=read(evidence/'ready.json')['service'])
            save(path, refs)
        info = refs[mode]
        if read(evidence/'ready.json') != {'port':info['port'], 'service':info['service']}:
            raise ValueError('recorder identity changed')
        state = docker(args, 'inspect', '-f', '{{.State.Running}} {{.Image}}', info['container'],
                       capture_output=True, text=True).stdout.strip()
        mounts = json.loads(docker(args,'inspect','-f','{{json .Mounts}}',info['container'],
                                   capture_output=True,text=True).stdout)
        if (state != 'true ' + manifest['image'] or (evidence/'incomplete').exists() or
                not any(m['Destination']=='/evidence' and Path(m['Source'])==evidence for m in mounts)):
            raise ValueError('original recorder is unavailable or its ledger is incomplete')
    return refs


def collect_repo(args, manifest, refs, mode, repo, pin):
    ref = refs[mode]
    evidence = args.root/mode/'service'
    for client in (['claude'] if mode == 'hook' else CLIENTS):
        for i in range(len(TASKS)):
            name = f"{repo.replace('/', '-')}-{client}-{i}"
            case = args.root/mode/name/'case.json'
            if case.exists():
                meta = read(case)
                if (meta.get('complete') and meta['id']==name and meta['pin']==pin and meta['repo']==repo
                        and meta['client']==client and (args.root/mode/name/'workspace').is_dir()
                        and meta['transcripts'] and all((case.parent/'home'/t).is_file() for t in meta['transcripts'])):
                    continue
                raise ValueError(f'{mode} {name}: unfinished case requires reconciliation')
            if (evidence/'incomplete').exists():
                raise ValueError(f'{mode} recorder requires reconciliation before another case')
            run_case(args, mode, ref['container'], ref['port'], manifest['image'], evidence, client, i,
                     repo, pin, args.root/'sources'/repo)


def collect_until_floor(args):
    with (args.root/'collection.lock').open('a') as lock:
        fcntl.flock(lock.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        measure(args)


def measure(args):
    manifest_path = args.root/'round.json'
    manifest = read(manifest_path)
    if manifest['dry']:
        raise ValueError('sample extension requires a field round')
    if manifest.get('field_measurement_complete'):
        final = read(args.root/'verdicts.json')
        if not (manifest['complete'] and manifest['launch_clearance'] and final['floor_met']
                and final['build']==manifest['sha256'] and all(r['verdict']!='pending' for r in final['rows'])):
            raise ValueError('final verdict and manifest disagree')
        return
    with args.binary.open('rb') as f:
        if file_digest(f,'sha256').hexdigest() != manifest['sha256']:
            raise ValueError('collector executable differs from the round')
    if check_detector(manifest['revision'],args.model_dir) != manifest['detector_revision']:
        raise ValueError('collector detector differs from the round')
    args.clients = manifest['client_models']
    args.dry_run = args.plant_login_control = False
    if manifest.setdefault('judge_models', list(args.judges)) != list(args.judges):
        raise ValueError('judge models differ from this field round')
    markers = launching_markers()
    schedule = registered(args.root, args.reserve_file, manifest)
    common = read(args.reserve_file).get('independent_after')
    initial = len(PINS[manifest['round']])
    if common is not None and (type(common) is not int or not initial <= common <= len(schedule)
                               or (common-initial) % 2 or (manifest['round'] == 'held-out' and common != initial)):
        raise ValueError('invalid shared checkpoint for independent sampling')
    if 'independent_after' in manifest and manifest['independent_after'] != common:
        raise ValueError('sampling policy changed during a round')
    manifest['independent_after'] = common
    modes = ('proxy', 'hook')
    scopes = manifest.setdefault('mode_pins', {mode:list(manifest['pins']) for mode in modes})
    frozen = manifest.setdefault('mode_floor_counts', {})
    if (set(scopes) != set(modes) or set(frozen) - set(modes) or
            max(len(pins) for pins in scopes.values()) != len(manifest['pins'])):
        raise ValueError('invalid mode scopes')
    for mode, pins in scopes.items():
        if (pins != schedule[:len(pins)] or len(pins) < initial or (len(pins)-initial) % 2 or
                pins != manifest['pins'] and (common is None or len(pins) < common or mode not in frozen)):
            raise ValueError('mode pins differ from the registered schedule')
        if mode in frozen:
            proof = read(args.root/'verdicts.json')
            if (common is None or len(pins) < common or proof['build'] != manifest['sha256'] or
                    frozen[mode] < MIN_NON_PLANTED or frozen[mode] != proof['judged_non_planted'][mode] or
                    proof.get('mode_pins', {}).get(mode) != pins or
                    any(r['verdict'] == 'pending' for r in proof['rows'] if r['mode'] == mode)):
                raise ValueError('mode lacks its recorded sample-floor evidence')
    refs = gateways(args, manifest)
    completed = dict.fromkeys(modes, 0)
    while True:
        schedule = registered(args.root, args.reserve_file, manifest)
        manifest.update(complete=False, launch_clearance=False)
        save(manifest_path, manifest)
        # Process each mode in pin order. When both use a repository its proxy sessions run first.
        with ThreadPoolExecutor(1) as hooks:
            pending = []
            for i, (repo, pin) in enumerate(manifest['pins']):
                proxy = completed['proxy'] <= i < len(scopes['proxy'])
                hook = completed['hook'] <= i < len(scopes['hook'])
                if not (proxy or hook):
                    continue
                fetch_pin(args.root, repo, pin)
                for work in pending:
                    if work.done():
                        work.result()
                if proxy:
                    collect_repo(args, manifest, refs, 'proxy', repo, pin)
                if hook:
                    pending.append(hooks.submit(collect_repo, args, manifest, refs, 'hook', repo, pin))
            for work in pending:
                work.result()
        completed = {mode:len(scopes[mode]) for mode in modes}
        try:
            preflight(raw_rows(args.root), markers)
        except ValueError:
            manifest.update(complete=True, launch_clearance=False)
            save(manifest_path, manifest)
            raise
        docs = {repo:public_files(args.root,repo,pin) for repo,pin in manifest['pins']}
        upper = {}
        for mode in refs:
            rows = read_mode(args.root, mode, manifest, docs)
            upper[mode] = sum(not r['planted'] and r['provenance']!='unproven' for r in rows)
        del rows, docs
        print('Verified non-planted candidate counts', upper, flush=True)
        independent = common is not None and min(completed.values()) >= common
        ready = (any(upper[mode] >= MIN_NON_PLANTED for mode in modes if mode not in frozen)
                 if independent else common is None and min(upper.values()) >= MIN_NON_PLANTED)
        if ready:
            manifest.update(complete=True, launch_clearance=True)
            save(manifest_path, manifest)
            for delay in (0, 5, 30):
                if delay: time.sleep(delay)
                rows = judge(args.root,*args.judges, workers=4)
                if all(r['verdict']!='pending' for r in rows):
                    break
            else:
                raise RuntimeError('judge requests remain pending; collectors retained')
            verdicts = read(args.root/'verdicts.json')
            print('Judged non-planted counts', verdicts['judged_non_planted'], flush=True)
            if independent:
                for mode, count in verdicts['judged_non_planted'].items():
                    if mode in frozen and frozen[mode] != count:
                        raise ValueError('a completed mode changed after sampling stopped')
                    if count >= MIN_NON_PLANTED:
                        frozen[mode] = count
            if verdicts['floor_met']:
                manifest['field_measurement_complete'] = True
                save(manifest_path,manifest)
                for mode, ref in refs.items():
                    stop_recorder(args,ref['container'],args.root/mode/'service')
                return
            save(manifest_path, manifest)
        for mode in modes:
            if mode in frozen:
                continue
            n = len(scopes[mode])
            extra = schedule[n:n+2]
            if len(extra) != 2:
                raise RuntimeError('extend the preregistered list; collectors retained')
            scopes[mode] = scopes[mode] + extra
            print('Expanding', mode, 'with registered pair', *[repo for repo, _ in extra], flush=True)
        manifest.update(complete=False, launch_clearance=False, pins=max(scopes.values(),key=len))
        save(manifest_path, manifest)


if __name__ == '__main__':
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--root', required=True, type=Path)
    p.add_argument('--binary', required=True, type=Path)
    p.add_argument('--model-dir', type=Path, default=Path.home()/'.cache/holdback/holdback-student')
    p.add_argument('--docker', default='docker')
    p.add_argument('--client-timeout', default=900, type=int, metavar='SECONDS',
                   help='maximum wall time per client session')
    p.add_argument('--reserve-file', required=True, type=Path)
    p.add_argument('--judges', required=True, nargs=2, metavar=('ANTHROPIC_MODEL','OPENAI_MODEL'))
    args = p.parse_args()
    if args.client_timeout <= 0:
        p.error('--client-timeout must be positive')
    os.umask(0o077)
    args.root = args.root.resolve(strict=True)
    args.binary = args.binary.resolve(strict=True)
    collect_until_floor(args)
