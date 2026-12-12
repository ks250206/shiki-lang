"""Only content-only pull requests can omit the binary matrix."""
import os
import subprocess


def docs_only(event, paths):
    return event == "pull_request" and bool(paths) and all(
        path in {b"README.md", b"README.ja.md", b"SECURITY.md"} or
        (path.startswith(b"docs/src/content/docs/") and path.endswith((b".md", b".mdx")))
        for path in paths
    )


if __name__ == "__main__":
    event = os.environ.get("GITHUB_EVENT_NAME")
    paths = []
    if event == "pull_request":
        # Compare the tested merge commit to its base. Retain both sides of renames.
        result = subprocess.run(["git", "diff", "--name-only", "-z", "--no-renames",
                                 "HEAD^1", "HEAD"], capture_output=True)
        if result.returncode == 0:
            paths = result.stdout.rstrip(b"\0").split(b"\0")
    print(f"docs_only={str(docs_only(event, paths)).lower()}")
