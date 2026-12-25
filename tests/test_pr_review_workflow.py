"""Static regression guards for the AI reviewer admission/concurrency contract.

No third-party YAML/parser dependencies are needed in Windows CI. This checks
our intentionally simple workflow layout, not GitHub's scheduler itself.
"""

import re
import unittest
from pathlib import Path


WORKFLOW = Path(__file__).resolve().parents[1] / ".github/workflows/pr-review.yml"


class PrReviewWorkflowTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.workflow = WORKFLOW.read_text(encoding="utf-8")
        # The review job is deliberately explicit, not inherited from a reusable
        # workflow. Anchor to its indentation to distinguish job/workflow scope.
        match = re.search(r"(?ms)^  review:\s*\n(.*?)(?=^  \w[\w-]*:|\Z)", cls.workflow)
        if match is None:
            raise AssertionError("Expected the explicit review job")
        cls.review = match.group(1)

    def test_only_admitted_review_jobs_share_the_cancellation_group(self):
        self.assertNotRegex(self.workflow, r"(?m)^concurrency:")
        self.assertRegex(self.review, r"(?m)^    concurrency:\s*$")
        self.assertIn(
            "      group: ai-pr-review-${{ github.event.pull_request.number || github.event.issue.number }}",
            self.review,
        )
        self.assertRegex(self.review, r"(?m)^      cancel-in-progress: true\s*$")

    def test_review_job_rejects_non_commands_and_untrusted_commenters(self):
        guard = re.search(r"(?ms)^    if: >-?\s*\n(.*?)(?=^    (?:\w[\w-]*:|#)|\Z)", self.review)
        self.assertIsNotNone(guard)
        # Keep the entire expression pinned: merely checking for a role or a
        # command substring would miss an accidental || instead of && bypass.
        expected = """
            github.event_name == 'pull_request' ||
            (
              github.event_name == 'issue_comment' &&
              github.event.issue.pull_request != null &&
              github.event.comment.user.type == 'User' &&
              contains(fromJSON('["OWNER","MEMBER","COLLABORATOR"]'), github.event.comment.author_association) &&
              (
                github.event.comment.body == '/review' ||
                startsWith(github.event.comment.body, '/ask ') ||
                github.event.comment.body == '/model' ||
                startsWith(github.event.comment.body, '/model ')
              )
            )
        """
        self.assertEqual(" ".join(guard.group(1).split()), " ".join(expected.split()))


if __name__ == "__main__":
    unittest.main()
