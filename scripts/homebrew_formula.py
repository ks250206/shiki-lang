"""Generate, verify, and monotonically update Formula/shiki.rb from SHA256SUMS.txt."""

import argparse
import re
import sys
from pathlib import Path

DEFAULT_REPO = "ks250206/shiki-lang"
TAG_RE = re.compile(r"^v((?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*))$")
SEMVER_RE = re.compile(
    r"^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)"
    r"(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?"
    r"(?:\+([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$"
)
NUMERIC_ID_RE = re.compile(r"^[0-9]+$")
FORMULA_VERSION_RE = re.compile(r'^[ \t]*version[ \t]+["\']([^"\']+)["\'][ \t]*$', re.M)
SHA256_RE = re.compile(r"^[0-9a-f]{64}$")
REPO_RE = re.compile(r"^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$")

HOMEBREW_TARGETS = (
    "aarch64-apple-darwin",
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
)


def require(ok, message):
    if not ok:
        raise ValueError(message)


def parse_semver(version):
    """Parse a SemVer 2.0.0 version string into (major, minor, patch, prerelease_tuple)."""
    require(isinstance(version, str) and bool(version), "version must be a non-empty string")
    match = SEMVER_RE.fullmatch(version)
    require(match is not None, f"invalid SemVer 2.0.0 version {version!r}")
    major, minor, patch = int(match.group(1)), int(match.group(2)), int(match.group(3))
    raw_pre = match.group(4)
    if raw_pre is None:
        prerelease = None
    else:
        parts = []
        for ident in raw_pre.split("."):
            if NUMERIC_ID_RE.fullmatch(ident):
                require(
                    ident == "0" or not ident.startswith("0"),
                    f"invalid SemVer 2.0.0 prerelease identifier {ident!r} in {version!r}",
                )
                parts.append((0, int(ident)))
            else:
                parts.append((1, ident))
        prerelease = tuple(parts)
    return major, minor, patch, prerelease


def compare_semver(left, right):
    """Compare two SemVer 2.0.0 versions per SemVer §11, returning -1, 0, or 1."""
    lmaj, lmin, lpat, lpre = parse_semver(left)
    rmaj, rmin, rpat, rpre = parse_semver(right)
    if (lmaj, lmin, lpat) != (rmaj, rmin, rpat):
        return -1 if (lmaj, lmin, lpat) < (rmaj, rmin, rpat) else 1
    if lpre is None and rpre is None:
        return 0
    if lpre is None:
        return 1
    if rpre is None:
        return -1
    for l_item, r_item in zip(lpre, rpre):
        if l_item != r_item:
            return -1 if l_item < r_item else 1
    if len(lpre) != len(rpre):
        return -1 if len(lpre) < len(rpre) else 1
    return 0


def extract_formula_version(text):
    """Extract and validate the single `version "..."` declaration from a Homebrew formula."""
    require(isinstance(text, str) and bool(text.strip()), "existing Homebrew formula is empty")
    matches = FORMULA_VERSION_RE.findall(text)
    require(
        len(matches) == 1,
        f"expected exactly one version declaration in existing formula, found {len(matches)}",
    )
    version = matches[0]
    parse_semver(version)
    return version


def update_formula_monotonic(target_path, incoming_version, incoming_content):
    """Conditionally write Formula/shiki.rb without allowing downgrades or prerelease overrides.

    Returns (status, detail) where status is one of:
    - "updated": formula was created or updated to a newer (or refreshed identical) version
    - "skipped_downgrade": existing version is newer than incoming_version (file untouched)
    - "skipped_prerelease": incoming prerelease cannot replace an existing stable release (file untouched)
    - "skipped_identical": existing version and file contents are already identical (file untouched)
    """
    target_path = Path(target_path)
    _, _, _, incoming_pre = parse_semver(incoming_version)
    require(isinstance(incoming_content, str) and bool(incoming_content), "incoming formula content is empty")

    if not target_path.exists():
        target_path.parent.mkdir(parents=True, exist_ok=True)
        target_path.write_text(incoming_content, encoding="utf-8")
        return "updated", f"created {target_path} for version {incoming_version}"

    existing_content = target_path.read_text(encoding="utf-8")
    existing_version = extract_formula_version(existing_content)
    _, _, _, existing_pre = parse_semver(existing_version)

    if incoming_pre is not None and existing_pre is None:
        return (
            "skipped_prerelease",
            f"refusing to replace stable formula version {existing_version} with prerelease {incoming_version}",
        )

    cmp = compare_semver(incoming_version, existing_version)
    if cmp < 0:
        return (
            "skipped_downgrade",
            f"existing formula version {existing_version} is newer than incoming {incoming_version}",
        )
    if cmp == 0 and existing_content == incoming_content:
        return (
            "skipped_identical",
            f"formula already up to date for version {incoming_version}",
        )

    target_path.write_text(incoming_content, encoding="utf-8")
    return "updated", f"updated {target_path} from {existing_version} to {incoming_version}"


def validate_tag(tag):
    require(isinstance(tag, str) and bool(tag), "release tag must be a non-empty string")
    match = TAG_RE.fullmatch(tag)
    require(
        match is not None,
        f"invalid release tag {tag!r}: expected exact stable SemVer tag vX.Y.Z",
    )
    return tag, match.group(1)


def validate_repo(repo):
    require(isinstance(repo, str) and REPO_RE.fullmatch(repo) is not None, f"invalid GitHub repo {repo!r}: expected owner/name")
    owner, name = repo.split("/", 1)
    require(owner not in (".", "..") and name not in (".", ".."), f"invalid GitHub repo {repo!r}")
    return repo


def validate_sha256(digest, label):
    require(isinstance(digest, str), f"{label}: SHA-256 digest must be a string")
    normalized = digest.lower()
    require(
        SHA256_RE.fullmatch(normalized) is not None,
        f"{label}: invalid SHA-256 digest {digest!r} (expected 64 hex characters)",
    )
    return normalized


def parse_sha256sums(text):
    """Parse a SHA256SUMS.txt file strictly, rejecting malformed or duplicate entries."""
    require(isinstance(text, str) and bool(text.strip()), "SHA256SUMS.txt is empty")
    checksums = {}
    for lineno, raw_line in enumerate(text.splitlines(), start=1):
        line = raw_line.rstrip("\r")
        if not line:
            continue
        match = re.fullmatch(r"([0-9a-fA-F]{64})[ \t]+\*?(\S+)", line)
        require(match is not None, f"SHA256SUMS.txt line {lineno}: malformed checksum entry {raw_line!r}")
        digest = match.group(1).lower()
        filename = match.group(2)
        require(filename not in checksums, f"SHA256SUMS.txt line {lineno}: duplicate entry for {filename!r}")
        checksums[filename] = digest
    require(checksums, "SHA256SUMS.txt contains no checksum entries")
    return checksums


def _assert_safe_ruby_literal(value, label):
    for forbidden in ('"', "\\", "#", "\n", "\r", "\0"):
        require(forbidden not in value, f"{label}: unsafe character {forbidden!r} in Ruby string literal")


def render_formula(tag, checksums, repo=DEFAULT_REPO):
    """Render deterministic Formula/shiki.rb for macOS arm64, Linux x86_64, and Linux arm64."""
    tag, version = validate_tag(tag)
    repo = validate_repo(repo)
    require(isinstance(checksums, dict), "checksums must be a mapping of filename to SHA-256 hex digest")

    target_hashes = {}
    for target in HOMEBREW_TARGETS:
        archive_name = f"shiki-{version}-{target}.zip"
        require(
            archive_name in checksums,
            f"missing SHA-256 checksum for required Homebrew target {target} ({archive_name})",
        )
        target_hashes[target] = validate_sha256(checksums[archive_name], archive_name)

    for label, val in (
        ("tag", tag),
        ("version", version),
        ("repo", repo),
        *((t, h) for t, h in target_hashes.items()),
    ):
        _assert_safe_ruby_literal(val, label)

    base_url = f"https://github.com/{repo}/releases/download/{tag}"
    mac_arm_url = f"{base_url}/shiki-{version}-aarch64-apple-darwin.zip"
    linux_x64_url = f"{base_url}/shiki-{version}-x86_64-unknown-linux-gnu.zip"
    linux_arm_url = f"{base_url}/shiki-{version}-aarch64-unknown-linux-gnu.zip"

    return (
        "# typed: false\n"
        "# frozen_string_literal: true\n"
        "\n"
        "class Shiki < Formula\n"
        '  desc "Statically typed, proof-oriented language for science and engineering"\n'
        f'  homepage "https://github.com/{repo}"\n'
        f'  version "{version}"\n'
        '  license "MIT"\n'
        "\n"
        "  on_macos do\n"
        "    on_arm do\n"
        f'      url "{mac_arm_url}"\n'
        f'      sha256 "{target_hashes["aarch64-apple-darwin"]}"\n'
        "    end\n"
        "  end\n"
        "\n"
        "  on_linux do\n"
        "    on_intel do\n"
        f'      url "{linux_x64_url}"\n'
        f'      sha256 "{target_hashes["x86_64-unknown-linux-gnu"]}"\n'
        "    end\n"
        "\n"
        "    on_arm do\n"
        f'      url "{linux_arm_url}"\n'
        f'      sha256 "{target_hashes["aarch64-unknown-linux-gnu"]}"\n'
        "    end\n"
        "  end\n"
        "\n"
        "  def install\n"
        '    libexec.install Dir["*"]\n'
        '    bin.write_exec_script libexec/"shiki"\n'
        "  end\n"
        "\n"
        "  test do\n"
        '    assert_equal "shiki #{version}", shell_output("#{bin}/shiki --version").strip\n'
        '    (testpath/"hello.shiki").write <<~EOS\n'
        "      fn main() effects { Console } {\n"
        '        println("Hello from Homebrew")\n'
        "      }\n"
        "    EOS\n"
        '    assert_equal "Hello from Homebrew", shell_output("#{bin}/shiki run #{testpath}/hello.shiki").strip\n'
        "  end\n"
        "end\n"
    )


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tag", required=True, help="Exact SemVer release tag (e.g. v0.11.0)")
    parser.add_argument("--checksums", type=Path, required=True, help="Path to staged SHA256SUMS.txt")
    parser.add_argument("--repo", default=DEFAULT_REPO, help="GitHub repository in owner/name format")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--output", type=Path, help="Write generated Formula/shiki.rb to this path")
    mode.add_argument("--check", type=Path, help="Verify an existing shiki.rb matches the generated output exactly")
    mode.add_argument(
        "--update-existing",
        type=Path,
        help="Monotonically update an existing tap Formula/shiki.rb only if missing or newer (SemVer 2.0.0)",
    )
    args = parser.parse_args(argv)

    require(args.checksums.is_file(), f"missing checksums file: {args.checksums}")
    checksums = parse_sha256sums(args.checksums.read_text(encoding="utf-8"))
    _, version = validate_tag(args.tag)
    rendered = render_formula(args.tag, checksums, repo=args.repo)

    if args.check:
        require(args.check.is_file(), f"missing formula file to verify: {args.check}")
        actual = args.check.read_text(encoding="utf-8")
        require(actual == rendered, f"{args.check} does not match expected Homebrew formula for {args.tag}")
        return 0

    if args.update_existing:
        status, detail = update_formula_monotonic(args.update_existing, version, rendered)
        print(f"{status}: {detail}")
        return 0

    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(rendered, encoding="utf-8")
    else:
        sys.stdout.write(rendered)
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except ValueError as exc:
        print(f"error: {exc}", file=sys.stderr)
        sys.exit(1)
