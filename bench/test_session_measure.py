"""Run with python -m unittest discover -s bench -p test_session_measure.py."""
from contextlib import ExitStack
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
from hashlib import sha256
from tempfile import TemporaryDirectory
import threading
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

import session_judge as judge
import session_record as record
import session_round as rounds


class SessionMeasurement(unittest.TestCase):
    def test_queued_repo_stops_before_creating_case_after_incident(self):
        with TemporaryDirectory() as temp:
            root = Path(temp)
            service = root/'hook/service'
            service.mkdir(parents=True)
            (service/'incomplete').touch()
            with patch.object(rounds, 'run_case') as start:
                with self.assertRaisesRegex(ValueError, 'requires reconciliation'):
                    rounds.collect_repo(SimpleNamespace(root=root), {}, {'hook':{}}, 'hook', 'fixture/repo', 'a'*40)
                start.assert_not_called()

    def test_extension_keeps_live_maps_and_excludes_unproven_and_plants(self):
        with ExitStack() as stack:
            root = Path(stack.enter_context(TemporaryDirectory()))
            binary = root/'binary'
            binary.write_bytes(b'fixture')
            initial = [list(pin) for pin in rounds.PINS['development']]
            extra = [['fixture/python','a'*40], ['fixture/rust','b'*40]]
            record.save(root/'round.json', dict(round='development', dry=False, pins=initial, revision='fixture',
                        sha256=sha256(b'fixture').hexdigest(), detector_revision='fixture', client_models={}))
            reserve = root/'pins.json'
            record.save(reserve, dict(order=extra))
            args = SimpleNamespace(root=root,binary=binary,model_dir=root,reserve_file=reserve,judges=['a','b'])
            refs = {mode:{'container':mode} for mode in ('proxy','hook')}
            opened = stack.enter_context(patch.object(rounds, 'gateways', return_value=refs))
            closed = stack.enter_context(patch.object(rounds, 'stop_recorder'))
            collect = stack.enter_context(patch.object(rounds, 'collect_repo'))
            for name in ('fetch_pin','public_files','launching_markers','raw_rows','preflight'):
                stack.enter_context(patch.object(rounds, name))
            stack.enter_context(patch.object(rounds, 'check_detector', return_value='fixture'))
            def mode_rows(root,mode,manifest,docs):
                count = 199 if mode=='hook' and len(manifest['pins'])==3 else 200
                return ([dict(planted=False,provenance='public')]*count +
                        [dict(planted=False,provenance='unproven'),dict(planted=True,provenance='synthetic')])
            stack.enter_context(patch.object(rounds, 'read_mode', side_effect=mode_rows))
            def verdict(root,*models,workers=1):
                m=json.loads((root/'round.json').read_text())
                self.assertTrue(m['launch_clearance'])
                self.assertEqual(m['pins'],initial+extra)
                record.save(root/'verdicts.json',dict(floor_met=True,judged_non_planted={'proxy':200,'hook':200},
                            rows=[{'verdict':'right'}], build=m['sha256']))
                return [{'verdict':'right'}]
            judgments=stack.enter_context(patch.object(rounds,'judge',side_effect=verdict))
            rounds.collect_until_floor(args)
            rounds.collect_until_floor(args)
            self.assertEqual(opened.call_count,1)
            self.assertEqual(closed.call_count,2)
            self.assertEqual(judgments.call_count,1)
            self.assertEqual(collect.call_count,10)
            for call in collect.call_args_list:
                self.assertIs(call.args[2],refs)
            record.save(reserve,dict(order=list(reversed(extra))))
            with self.assertRaises(ValueError):
                rounds.registered(root,reserve,json.loads((root/'round.json').read_text()))

    def test_independent_extension_requires_verdicts_and_keeps_the_completed_scope(self):
        for round_name, fast, slow in [('development','proxy','hook'), ('development','hook','proxy'),
                                       ('held-out','proxy','hook'), ('held-out','hook','proxy')]:
            with self.subTest(round=round_name, fast=fast), ExitStack() as stack:
                root = Path(stack.enter_context(TemporaryDirectory()))
                binary = root/'binary'
                binary.write_bytes(b'fixture')
                initial = [list(pin) for pin in rounds.PINS[round_name]]
                common = len(initial) if round_name == 'held-out' else len(initial) + 2
                extra = [[f'fixture/repo-{i}', digit*40] for i, digit in enumerate('abcdef')]
                record.save(root/'round.json', dict(round=round_name, dry=False, pins=initial, revision='fixture',
                            sha256=sha256(b'fixture').hexdigest(), detector_revision='fixture', client_models={}))
                reserve = root/'pins.json'
                record.save(reserve, dict(order=extra, independent_after=common))
                args = SimpleNamespace(root=root, binary=binary, model_dir=root, reserve_file=reserve, judges=['a','b'])
                refs = {m:{'container':m} for m in ('proxy','hook')}
                stack.enter_context(patch.object(rounds,'gateways',return_value=refs))
                closed = stack.enter_context(patch.object(rounds,'stop_recorder'))
                for name in ('fetch_pin','public_files','launching_markers','raw_rows','preflight'):
                    stack.enter_context(patch.object(rounds,name))
                stack.enter_context(patch.object(rounds,'check_detector',return_value='fixture'))
                def collect(args, manifest, refs, mode, repo, pin):
                    if mode==slow and repo==extra[-2][0] and not (root/'resume').exists():
                        raise RuntimeError('fixture pause')
                observed = stack.enter_context(patch.object(rounds,'collect_repo',side_effect=collect))
                def mode_rows(root, mode, manifest, docs):
                    count = 210 if mode==fast or len(manifest['mode_pins'][slow])==9 else 40
                    return [dict(planted=False,provenance='public')]*count
                stack.enter_context(patch.object(rounds,'read_mode',side_effect=mode_rows))
                reaches_floor_on_shared = round_name == 'held-out' and fast == 'hook'
                checkpoints = []
                def verdict(root,*models,workers=1):
                    m=rounds.read(root/'round.json')
                    fast_n, slow_n = (len(m['mode_pins'][mode]) for mode in (fast,slow))
                    checkpoints.append((fast_n,slow_n))
                    fast_count = 199 if fast_n == common and not reaches_floor_on_shared else 200
                    counts = {fast:fast_count, slow:201 if slow_n==9 else 40}
                    rows = [dict(mode=mode,verdict='right') for mode in (fast,slow)]
                    record.save(root/'verdicts.json',dict(judged_non_planted=counts, floor_met=min(counts.values())>=200,
                                mode_pins=m['mode_pins'],rows=rows,build=m['sha256']))
                    return rows
                stack.enter_context(patch.object(rounds,'judge',side_effect=verdict))
                with self.assertRaisesRegex(RuntimeError,'fixture pause'):
                    rounds.collect_until_floor(args)
                partial=rounds.read(root/'round.json')
                self.assertEqual(partial['mode_floor_counts'],{fast:200})
                self.assertEqual(closed.call_count,0)
                (root/'resume').touch()
                rounds.collect_until_floor(args)
                final=rounds.read(root/'round.json')
                fast_scope = common if reaches_floor_on_shared else common + 2
                expected = [(common,common), (fast_scope,9)]
                if not reaches_floor_on_shared:
                    expected.insert(1, (fast_scope,fast_scope))
                self.assertEqual(checkpoints,expected)
                self.assertEqual(final['mode_pins'][fast],initial+extra[:fast_scope-len(initial)])
                self.assertEqual(final['mode_pins'][slow],initial+extra)
                self.assertTrue(final['field_measurement_complete'])
                extra_slow = {repo for repo,_ in extra[fast_scope-len(initial):]}
                self.assertFalse(any(c.args[3]==fast and c.args[4] in extra_slow
                                     for c in observed.call_args_list))
                self.assertEqual(closed.call_count,2)

    def test_bailian_key_uses_only_official_workspace_endpoints(self):
        host = 'fixture.maas.aliyuncs.com'
        for url in (host, 'https://' + host + '/compatible-mode/'):
            self.assertEqual(record.bailian_base(url), 'https://' + host + '/compatible-mode')
        for url in ('http://' + host, host + '.invalid', host + '/unexpected',
                    'https://user@' + host, host + ':8443', host + '?redirect=fixture'):
            with self.subTest(url=url), self.assertRaises(ValueError):
                record.bailian_base(url)

    def test_account_excludes_withheld_work_and_cached_prefix(self):
        # Drive the actual recording boundary with a deterministic service. The second answer withholds
        # its partially processed result, and the third reuses a prefix with no new substitutions.
        ph = '[PRIVATE_EMAIL_1]'
        other = '[PRIVATE_EMAIL_2]'
        value = 'fixture@example.invalid'
        case = {'id': 'read', 'provider': 'anthropic', 'repo': 'fixture/repository', 'hook_token': 'fixture'}
        saved = {ph: value, other: 'previous@example.invalid'}
        count = 0

        class Service(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass
            def answer(self, value):
                raw = json.dumps(value).encode()
                self.send_response(200)
                self.send_header('Content-Length', str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)
            def do_GET(self):
                rows = ([dict(value=value, placeholder=ph, context=f'«{value}»', detected=1, matched=count-1)]
                        if count else [])
                self.answer(rows)
            def do_POST(self):
                nonlocal count
                event = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
                count += event['fixture_delta']
                fields = {'hookSpecificOutput': {'updatedToolOutput': 'replacement'}}
                if event['fixture_withheld']:
                    fields['systemMessage'] = '[withheld: fixture]'
                self.answer(fields)

        with ExitStack() as stack:
            root = Path(stack.enter_context(TemporaryDirectory()))
            stack.enter_context(patch.object(record, 'ROOT', root))
            (root/'state').mkdir()
            record.save(root/'state/values.json', {'values': saved})
            record.save(root/'case.json', case)
            def start(cls):
                server = ThreadingHTTPServer(('127.0.0.1', 0), cls)
                threading.Thread(target=server.serve_forever, daemon=True).start()
                stack.callback(server.server_close)
                stack.callback(server.shutdown)
                return f'http://127.0.0.1:{server.server_port}'
            recorder = record.Recorder('hook', True)
            recorder.secret = 'fixture'
            recorder.proc = Mock()
            recorder.proc.poll.return_value = None
            recorder.base = start(Service)
            front = start(record.handler(recorder, False))
            for delta, withheld in [(2, False), (1, True), (0, False)]:
                msg = dict(hook_event_name='PostToolUse', fixture_delta=delta, fixture_withheld=withheld)
                response = record.request(front+'/_holdback/hook', 'POST', json.dumps(msg).encode(), {record.SECRET: 'fixture'})
                self.assertEqual(response[0], 200)
            record.request(front+'/barrier')
            events = [json.loads(line) for line in (root/'exchanges.jsonl').read_text().splitlines()]
            self.assertEqual([dict(e['delivered']) for e in events], [{ph: 2}, {}, {}])
            self.assertEqual([dict(e['excluded']) for e in events], [{}, {ph: 1}, {}])
            review = json.loads((root/'review.json').read_text())
            self.assertEqual(set(review['ever_saved']), {ph, other})
            self.assertEqual(review['seen'][ph]['matched'], 2)
            self.assertEqual(record.totals(review['seen'])[other], 0)

    def test_gate_handles_context_delimiters_and_encoded_markers(self):
        for context in ['read fixture-«login» here', r'read fixture\u002dlogin', 'fixture%2Dlogin', 'ＦＩＸＴＵＲＥ-login']:
            with self.subTest(context=context), self.assertRaises(ValueError):
                judge.preflight([{'value': 'word', 'context': context}], {'fixture-login'})

    def test_only_planted_occurrences_and_fragments_are_excluded(self):
        token = 'Fixture-Sample-Token'
        cases = [dict(plants=[token], files={'config': f'KEY={token}\n'})]
        self.assertTrue(judge.planted_fragment('Sample', 'KEY=Fixture-«Sample»-Token', cases))
        self.assertFalse(judge.planted_fragment('Sample', 'docs: «Sample» output', cases))

    def test_rates_preserve_weights_and_unsure_counts(self):
        def row(verdict, n):
            return dict(verdict=verdict, replacements=n, primary={'reason': 'ordinary word'})
        result = judge.metrics([row('right', 3), row('wrong', 7), row('unsure', 100), row('right', 0)])
        self.assertEqual(result['entries']['total'], 3)
        self.assertEqual(result['replacements']['rate'], .7)
        self.assertEqual(result['unsure_share'], .25)
        self.assertEqual(result['wrong_classes_by_replacements'], [('ordinary word', 7)])
        self.assertIsNone(judge.metrics([])['replacements']['rate'])

    def test_judge_repairs_metadata_without_changing_the_vote(self):
        sample = dict(value='fixture', context='«fixture»', **{'class':'SECRET'})
        malformed = dict(verdict='wrong', reason='ordinary word', standin='FIXTURE')
        repaired = dict(verdict='wrong', reason='other', standin='example')
        for vendor in ('anthropic', 'openai'):
            with patch.object(judge, 'request_verdict', side_effect=[(malformed, 'm'), (repaired, 'm')]) as ask:
                vote = judge.get_verdict(vendor, '', 'm', '', sample, {'private-fixture'})
                self.assertEqual(vote, dict(verdict='wrong', reason='ordinary word', standin='example', model='m'))
                self.assertEqual(ask.call_args_list[0].args[-1], judge.PROMPT)
                self.assertNotIn('FIXTURE', ask.call_args_list[1].args[-1])
        with patch.object(judge, 'request_verdict', side_effect=[(dict(malformed, reason='typo'), 'm'), (repaired, 'm')]):
            vote = judge.get_verdict('openai', '', 'm', '', sample, set())
            self.assertEqual(vote['reason'], 'other')
        for invalid in [(dict(repaired, verdict='unsure'), 'm'), (repaired, 'different'),
                        (dict(repaired, standin='private-fixture'), 'm')]:
            with patch.object(judge, 'request_verdict', side_effect=[(malformed, 'm'), invalid]):
                with self.assertRaises(ValueError):
                    judge.get_verdict('openai', '', 'm', '', sample, {'private-fixture'})

    def test_retry_and_disagreement_on_secondary_sample(self):
        def batch(root, mode, manifest, documents):
            return [dict(id=str(i), mode=mode, dataset='fixture', build='fixture', replacements=i+1, planted=False,
                         provenance='public', value=f'fixture word {i}', context=f'word «{i}»', **{'class': 'SECRET'})
                    for i in range(5)]

        unavailable = True
        calls = []
        def verdict(vendor, base, model, key, row, markers):
            calls.append(vendor)
            if vendor == 'openai' and unavailable:
                raise OSError('fixture judge unavailable')
            return dict(verdict='wrong' if vendor == 'anthropic' else 'right', model=model,
                        reason='ordinary word' if vendor == 'anthropic' else None, standin=None)

        with ExitStack() as stack:
            root = Path(stack.enter_context(TemporaryDirectory()))
            record.save(root/'round.json', dict(complete=True, launch_clearance=True, dry=True, pins=[],
                                                round='development', sha256='fixture'))
            stack.enter_context(patch.object(judge, 'raw_rows', return_value=[]))
            stack.enter_context(patch.object(judge, 'launching_markers', return_value=set()))
            stack.enter_context(patch.object(judge, 'read_mode', batch))
            stack.enter_context(patch.object(judge, 'get_verdict', verdict))
            first = judge.judge(root, workers=4)
            self.assertEqual(sum(r['verdict'] == 'pending' for r in first), 2)
            self.assertEqual([r['id'] for r in first], [str(i) for i in range(5)]*2)
            self.assertEqual(len(json.loads((root/'judge-votes.json').read_text())), 10)
            self.assertEqual(calls.count('anthropic'), 10)
            self.assertEqual(calls.count('openai'), 2)
            calls.clear()
            unavailable = False
            second = judge.judge(root, workers=4)
            self.assertEqual(calls, ['openai', 'openai'])
            self.assertEqual(sum(r['verdict'] == 'unsure' for r in second), 2)
            self.assertFalse(json.loads((root/'verdicts.json').read_text())['held_out_pass'])
