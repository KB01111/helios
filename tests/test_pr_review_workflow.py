"""Regression guards for the AI reviewer admission/concurrency contract.

Run the exact command gate against representative event payloads; the other
assertions check workflow/job structure, not GitHub's scheduler itself.
"""

import json
import os
import re
import subprocess
import tempfile
import textwrap
import unittest
from pathlib import Path


WORKFLOW = Path(__file__).resolve().parents[1] / ".github/workflows/pr-review.yml"


class PrReviewWorkflowTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.workflow = WORKFLOW.read_text(encoding="utf-8")
        cls.review = cls.job("review")
        cls.command = cls.job("command")

    @classmethod
    def job(cls, name):
        # Anchor to the job indentation to distinguish job/workflow scope.
        match = re.search(
            rf"(?ms)^  {name}:\s*\n(.*?)(?=^  \w[\w-]*:|\Z)", cls.workflow
        )
        return match.group(1) if match is not None else ""

    def test_only_admitted_review_jobs_share_the_cancellation_group(self):
        self.assertNotRegex(self.workflow, r"(?m)^concurrency:")
        self.assertNotRegex(self.command, r"(?m)^    concurrency:")
        self.assertRegex(self.review, r"(?m)^    concurrency:\s*$")
        self.assertIn(
            "      group: ai-pr-review-${{ github.event.pull_request.number || github.event.issue.number }}",
            self.review,
        )
        self.assertRegex(self.review, r"(?m)^      cancel-in-progress: true\s*$")

    def test_command_gate_only_runs_for_trusted_human_pr_comments(self):
        guard = re.search(r"(?ms)^    if: >-?\s*\n(.*?)(?=^    (?:\w[\w-]*:|#)|\Z)", self.command)
        self.assertIsNotNone(guard)
        expected = """
            github.event_name == 'issue_comment' &&
            github.event.issue.pull_request != null &&
            github.event.comment.user.type == 'User' &&
            contains(fromJSON('["OWNER","MEMBER","COLLABORATOR"]'), github.event.comment.author_association) &&
            (
              contains(github.event.comment.body, '/review') ||
              contains(github.event.comment.body, '/ask') ||
              contains(github.event.comment.body, '/model')
            )
        """
        self.assertEqual(" ".join(guard.group(1).split()), " ".join(expected.split()))
        self.assertIn("    permissions: {}", self.command)

    def test_review_job_requires_successful_admission_for_comments(self):
        self.assertRegex(self.review, r"(?m)^    needs: command\s*$")
        guard = re.search(r"(?ms)^    if: >-?\s*\n(.*?)(?=^    (?:\w[\w-]*:|#)|\Z)", self.review)
        self.assertIsNotNone(guard)
        expected = """
            !cancelled() &&
            (
              github.event_name == 'pull_request' ||
              (needs.command.result == 'success' && needs.command.outputs.admitted == 'true')
            )
        """
        self.assertEqual(" ".join(guard.group(1).split()), " ".join(expected.split()))

    def test_exact_gate_normalizes_whitespace_without_admitting_non_commands(self):
        match = re.search(r"(?ms)^          node <<'NODE'\n(.*?)^          NODE\s*$", self.command)
        self.assertIsNotNone(match)
        script = textwrap.dedent(match.group(1))
        cases = {
            "/review": True,
            "/review ": True,
            "/review\n": True,
            " \t/review\r\n": True,
            "/model\n": True,
            "/model gemini-helium ": True,
            "/model\tgemini-helium": True,
            "/ask\nwhat changed?": True,
            "/ask what changed?\n": True,
            "/ask ": False,
            "/reviewed": False,
            "/review unrelated text": False,
            "Please /review this": False,
            "/modelled": False,
            "/fix": False,
            "/REVIEW": False,
            "Thanks!": False,
            "": False,
        }
        with tempfile.TemporaryDirectory() as directory:
            event, output = (Path(directory) / name for name in ("event.json", "output"))
            env = dict(os.environ, GITHUB_EVENT_PATH=str(event), GITHUB_OUTPUT=str(output))
            for body, admitted in cases.items():
                with self.subTest(body=body):
                    event.write_text(json.dumps({"comment": {"body": body}}), encoding="utf-8")
                    output.write_text("", encoding="utf-8")
                    result = subprocess.run(
                        ["node", "-"], input=script, text=True, env=env, check=True, capture_output=True
                    )
                    expected_log = (
                        "Documented review command admitted." if admitted
                        else "No documented slash command; review skipped."
                    )
                    self.assertEqual(result.stdout.strip(), expected_log)
                    self.assertEqual(output.read_text(encoding="utf-8"), f"admitted={str(admitted).lower()}\n")


if __name__ == "__main__":
    unittest.main()
