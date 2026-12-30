"""Offline tests for the pre-tag release gate. Never contact GitHub or create tags."""
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import call, patch

ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location('release', ROOT / 'scripts/ci/daily-release.py')
release = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(release)


class ReleaseGateTest(unittest.TestCase):
    def setUp(self):
        # The gate reads the real release metadata but all git operations are mocked.
        for name in ('MANIFEST', 'LOCKFILE', 'NOTES', 'MOBILE'):
            self.enterContext(patch.object(release, name, ROOT / getattr(release, name)))
        self.run_command = self.enterContext(patch.object(release, 'run'))
        self.output = self.enterContext(patch.object(release, 'output'))
        self.output.side_effect = lambda *args: {
            'branch': 'main', 'status': '', 'rev-parse': 'candidate', 'tag': '',
        }[args[1]]
        self.check = call('bash', 'scripts/ci/release-check.sh')

    def test_failed_check_stops_before_tag_and_push(self):
        self.run_command.side_effect = subprocess.CalledProcessError(1, 'check')
        with self.assertRaises(subprocess.CalledProcessError):
            release.publish_candidate()
        self.assertEqual(self.run_command.call_args_list, [self.check])

    def test_new_commit_or_dirty_files_invalidate_checks(self):
        for last in ('other', 'dirty'):
            with self.subTest(last=last):
                self.run_command.reset_mock()
                self.output.side_effect = [
                    'main', '', 'candidate', '', 'main', '', 'candidate',
                    'main', ' M file' if last == 'dirty' else '', last,
                ]
                with self.assertRaises(SystemExit):
                    release.publish_candidate()
                self.assertEqual(self.run_command.call_args_list, [self.check])

    def test_scheduled_retry_does_not_dispatch_after_failure(self):
        self.output.return_value = json.dumps({
            'tagName': 'v0.0.1', 'publishedAt': '2020-01-01T00:00:00Z',
            'isDraft': False, 'isPrerelease': False,
        })
        self.output.side_effect = [self.output.return_value, release.MANIFEST.read_text()]
        with (patch.object(release, 'tag_commit', return_value='pending'),
              patch.object(release, 'require_ancestor'),
              patch.object(release, 'has_changes', side_effect=[True, False]),
              patch.object(release, 'build_started_or_succeeded', return_value=False),
              patch.object(release, 'check_candidate', side_effect=SystemExit('failed')),
              patch.object(release, 'dispatch') as dispatch):
            with self.assertRaisesRegex(SystemExit, 'failed'):
                release.daily_release('test/repo', True)
            dispatch.assert_not_called()

    def test_existing_tag_never_gets_replaced(self):
        self.output.side_effect = ['main', '', 'candidate', 'existing']
        with self.assertRaisesRegex(SystemExit, 'already exists'):
            release.publish_candidate()
        self.run_command.assert_not_called()

    def test_verified_commit_is_tagged_and_pushed_atomically(self):
        release.publish_candidate()
        tag = 'v' + release.tomllib.loads(release.MANIFEST.read_text())['package']['version']
        self.assertEqual(self.run_command.call_args_list, [
            self.check,
            call('git', 'tag', '-a', tag, 'candidate', '-m', f'ParaPi {tag}'),
            call('git', 'push', '--atomic', 'origin', 'candidate:refs/heads/main', f'refs/tags/{tag}'),
        ])

    def test_preflight_stops_on_compiler_lint_or_test_failure(self):
        with tempfile.TemporaryDirectory() as tmp:
            tools = Path(tmp)
            (tools / 'debug').mkdir()
            (tools / 'debug/acp-fixture').touch()
            for name in ('python3', 'node', 'cargo', 'flutter'):
                script = tools / name
                script.write_text('#!/bin/bash\necho "$*" >> "$LOG"\n[[ "$*" != "$FAIL" ]] || exit 17\n')
                script.chmod(0o755)
            log = tools / 'commands'
            for failure in ('check --workspace --all-targets --locked',
                            'clippy --workspace --all-targets --locked -- -D warnings',
                            'test --workspace --locked', 'test --locked --workspace',
                            'test --locked --features ui-tests --bin work-desktop', 'test --no-pub'):
                with self.subTest(failure=failure):
                    log.write_text('')
                    env = dict(os.environ, PATH=tmp + os.pathsep + os.environ['PATH'],
                               CARGO_TARGET_DIR=tmp, FAIL=failure, LOG=str(log))
                    result = subprocess.run(['bash', ROOT / 'scripts/ci/release-check.sh'], env=env)
                    self.assertEqual(result.returncode, 17)
                    self.assertEqual(log.read_text().splitlines()[-1], failure)


if __name__ == '__main__':
    unittest.main()
