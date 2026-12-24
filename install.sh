#!/bin/sh
# Official POSIX installer for the Shiki CLI (Linux x86_64 and macOS arm64).
#
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/ks250206/shiki-lang/main/install.sh | sh
#   curl -fsSL https://raw.githubusercontent.com/ks250206/shiki-lang/main/install.sh | sh -s -- --version v0.10.0
#
# Environment variables:
#   SHIKI_VERSION            Release tag (vX.Y.Z or X.Y.Z) or "latest" (default: latest)
#   SHIKI_INSTALL_DIR        Bundle install directory (default: ${XDG_DATA_HOME:-$HOME/.local/share}/shiki)
#   SHIKI_BIN_DIR            Executable shim directory (default: $HOME/.local/bin)
#   SHIKI_NO_SHIM            Set to 1/true to skip creating a shim in SHIKI_BIN_DIR
#   SHIKI_VERIFY_ATTESTATION Set to 1/true to require `gh attestation verify` before installing
#   SHIKI_RELEASE_BASE_URL   Override releases base URL (default: https://github.com/<repo>/releases)
#   SHIKI_REPO               Override GitHub repository (default: ks250206/shiki-lang)
#   GITHUB_TOKEN / GH_TOKEN  Optional token for release requests and attestation verification

set -eu

DEFAULT_REPO="ks250206/shiki-lang"
REPO="${SHIKI_REPO:-$DEFAULT_REPO}"
VERSION="${SHIKI_VERSION:-latest}"
BASE_URL="${SHIKI_RELEASE_BASE_URL:-}"
INSTALL_DIR="${SHIKI_INSTALL_DIR:-}"
BIN_DIR="${SHIKI_BIN_DIR:-}"
NO_SHIM="${SHIKI_NO_SHIM:-0}"
VERIFY_ATTESTATION="${SHIKI_VERIFY_ATTESTATION:-0}"
TOKEN="${GITHUB_TOKEN:-${GH_TOKEN:-}}"

TMP_DIR=""
STAGE_DIR=""
SHIM_TMP=""

usage() {
  cat <<'EOF'
Official Shiki CLI installer (Linux x86_64 and macOS arm64, no sudo required)

Usage:
  install.sh [OPTIONS]

Options:
  --version <vX.Y.Z|latest>  Release version to install (default: latest)
  --dir <path>               Install directory for the CLI bundle
                             (default: ${XDG_DATA_HOME:-$HOME/.local/share}/shiki)
  --bin-dir <path>           Directory for the `shiki` command shim
                             (default: $HOME/.local/bin)
  --no-shim                  Do not create a shim in --bin-dir
  --verify-attestation       Verify GitHub Artifact Attestation via `gh` (fail-closed)
  --base-url <url>           Override release base URL (for mirrors or local testing)
  --repo <owner/name>        Override GitHub repository (default: ks250206/shiki-lang)
  -h, --help                 Show this help message
EOF
}

say() {
  printf '%s\n' "$*"
}

err() {
  printf 'error: %s\n' "$*" >&2
}

die() {
  err "$*"
  exit 1
}

cleanup() {
  if [ -n "${SHIM_TMP:-}" ] && [ -e "$SHIM_TMP" ]; then
    rm -f "$SHIM_TMP" || true
  fi
  if [ -n "${STAGE_DIR:-}" ] && [ -d "$STAGE_DIR" ]; then
    rm -rf "$STAGE_DIR" || true
  fi
  if [ -n "${TMP_DIR:-}" ] && [ -d "$TMP_DIR" ]; then
    rm -rf "$TMP_DIR" || true
  fi
}

trap cleanup EXIT
trap 'cleanup; exit 130' INT
trap 'cleanup; exit 143' TERM

has_ctrl_newline() {
  _nl="$(printf '\n_')"
  _nl="${_nl%_}"
  _cr="$(printf '\r')"
  case "$1" in
    *"$_nl"*|*"$_cr"*) return 0 ;;
    *) return 1 ;;
  esac
}

parse_bool() {
  case "${1:-}" in
    1|true|TRUE|yes|YES) printf '1\n' ;;
    ""|0|false|FALSE|no|NO) printf '0\n' ;;
    *) die "invalid boolean value for ${2}: '${1}' (expected true/false/1/0)" ;;
  esac
}

validate_repo() {
  _r="$1"
  case "$_r" in
    ""|*/*/*|/*|*/|*[!A-Za-z0-9_./-]*)
      return 1
      ;;
    */*)
      _owner="${_r%%/*}"
      _name="${_r#*/}"
      if [ -z "$_owner" ] || [ -z "$_name" ] || [ "$_owner" = "." ] || [ "$_owner" = ".." ] || [ "$_name" = "." ] || [ "$_name" = ".." ]; then
        return 1
      fi
      return 0
      ;;
    *)
      return 1
      ;;
  esac
}

validate_semver() {
  _v="$1"
  case "$_v" in
    v*) _v="${_v#v}" ;;
  esac
  # Reject empty, leading/trailing/consecutive dots, and any non-digit/dot char (including newlines, slashes, spaces).
  case "$_v" in
    ""|.*|*.|*..*|*[!0-9.]*)
      return 1
      ;;
  esac
  _old_ifs="$IFS"
  IFS='.'
  set -f
  # shellcheck disable=SC2086
  set -- $_v
  set +f
  IFS="$_old_ifs"
  if [ "$#" -ne 3 ]; then
    return 1
  fi
  for _part in "$1" "$2" "$3"; do
    case "$_part" in
      ""|0[0-9]*)
        return 1
        ;;
    esac
  done
  RESOLVED_VERSION="$1.$2.$3"
  RESOLVED_TAG="v$RESOLVED_VERSION"
  return 0
}

detect_target() {
  _os="$(uname -s)"
  _arch="$(uname -m)"
  case "$_os" in
    Linux)
      case "$_arch" in
        x86_64|amd64)
          printf '%s\n' "x86_64-unknown-linux-gnu"
          return 0
          ;;
      esac
      ;;
    Darwin)
      case "$_arch" in
        arm64|aarch64)
          printf '%s\n' "aarch64-apple-darwin"
          return 0
          ;;
      esac
      ;;
  esac
  die "unsupported platform: ${_os} ${_arch}. Supported POSIX targets: Linux x86_64 (x86_64-unknown-linux-gnu) and macOS arm64 (aarch64-apple-darwin). On Windows x64, use install.ps1."
}

abs_target_dir() {
  _raw="$1"
  if [ -z "$_raw" ]; then
    die "install path must not be empty"
  fi
  if has_ctrl_newline "$_raw"; then
    die "install path must not contain newline characters"
  fi
  _p="$_raw"
  while [ "$_p" != "/" ] && [ "${_p%/}" != "$_p" ]; do
    _p="${_p%/}"
  done
  if [ "$_p" = "/" ]; then
    die "refusing to use '/' as an install directory"
  fi
  _base="$(basename "$_p")"
  if [ "$_base" = "." ] || [ "$_base" = ".." ] || [ -z "$_base" ]; then
    die "invalid install directory: $_raw"
  fi
  _dir="$(dirname "$_p")"
  mkdir -p "$_dir"
  _abs_dir="$(cd "$_dir" && pwd)"
  if [ "$_abs_dir" = "/" ]; then
    printf '/%s\n' "$_base"
  else
    printf '%s/%s\n' "$_abs_dir" "$_base"
  fi
}

sh_quote() {
  printf "'%s'" "$(printf '%s' "$1" | sed "s/'/'\\\\''/g")"
}

prepare_curl_auth() {
  CURL_AUTH_CFG=""
  if [ -z "$TOKEN" ]; then
    return 0
  fi
  if has_ctrl_newline "$TOKEN"; then
    die "GITHUB_TOKEN / GH_TOKEN must not contain newline characters"
  fi
  _escaped="$(printf '%s' "$TOKEN" | sed 's/\\/\\\\/g; s/"/\\"/g')"
  CURL_AUTH_CFG="$TMP_DIR/curl-auth.cfg"
  (
    umask 077
    printf 'header = "Authorization: Bearer %s"\n' "$_escaped" > "$CURL_AUTH_CFG"
  )
}

curl_download() {
  _url="$1"
  _dest="$2"
  if [ -n "${CURL_AUTH_CFG:-}" ]; then
    curl -fsSL --retry 3 --retry-delay 2 -K "$CURL_AUTH_CFG" -o "$_dest" "$_url"
  else
    curl -fsSL --retry 3 --retry-delay 2 -o "$_dest" "$_url"
  fi
}

resolve_latest_tag() {
  _latest_url="${BASE_URL}/latest"
  if [ -n "${CURL_AUTH_CFG:-}" ]; then
    _effective="$(curl -fsSL --retry 3 --retry-delay 2 -K "$CURL_AUTH_CFG" -o /dev/null -w '%{url_effective}' "$_latest_url")" \
      || die "failed to query latest release at ${_latest_url}"
  else
    _effective="$(curl -fsSL --retry 3 --retry-delay 2 -o /dev/null -w '%{url_effective}' "$_latest_url")" \
      || die "failed to query latest release at ${_latest_url}"
  fi
  case "$_effective" in
    */tag/*)
      _raw_tag="${_effective##*/tag/}"
      _raw_tag="${_raw_tag%%[?#]*}"
      _raw_tag="${_raw_tag%/}"
      ;;
    *)
      die "could not resolve latest release tag from ${_latest_url} (got ${_effective}); pass --version vX.Y.Z explicitly"
      ;;
  esac
  if ! validate_semver "$_raw_tag"; then
    die "resolved latest release tag '${_raw_tag}' is not a valid stable release tag (expected vX.Y.Z)"
  fi
}

compute_sha256() {
  _file="$1"
  if command -v sha256sum >/dev/null 2>&1; then
    _raw="$(sha256sum < "$_file" | awk '{print $1}')"
  elif command -v shasum >/dev/null 2>&1; then
    _raw="$(shasum -a 256 < "$_file" | awk '{print $1}')"
  elif command -v openssl >/dev/null 2>&1; then
    _raw="$(openssl dgst -sha256 "$_file" | awk '{print $NF}')"
  else
    die "no SHA-256 verification tool found (install sha256sum, shasum, or openssl)"
  fi
  _digest="$(printf '%s' "$_raw" | tr 'A-F' 'a-f')"
  case "$_digest" in
    *[!0-9a-f]*|"")
      die "failed to compute valid SHA-256 digest for ${_file}"
      ;;
  esac
  if [ "${#_digest}" -ne 64 ]; then
    die "unexpected SHA-256 digest length for ${_file}"
  fi
  printf '%s\n' "$_digest"
}

lookup_checksum() {
  _sums_file="$1"
  _archive_name="$2"
  awk -v target="$_archive_name" '
    {
      line = $0
      sub(/\r$/, "", line)
      if (line == "") next
      if (match(line, /^[0-9a-fA-F]{64}[ \t]+\*?/)) {
        digest = tolower(substr(line, 1, 64))
        name = substr(line, RLENGTH + 1)
        if (name == target) {
          count++
          found = digest
        }
      }
    }
    END {
      if (count == 1) {
        print found
      }
    }
  ' "$_sums_file"
}

extract_zip() {
  _zip="$1"
  _dest="$2"
  mkdir -p "$_dest"
  if command -v unzip >/dev/null 2>&1; then
    unzip -q "$_zip" -d "$_dest"
  elif command -v python3 >/dev/null 2>&1; then
    python3 -m zipfile -e "$_zip" "$_dest"
  else
    die "no ZIP extraction tool found (install unzip or python3)"
  fi
}

parse_args() {
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --version)
        [ "$#" -ge 2 ] || { err "--version requires an argument"; exit 2; }
        VERSION="$2"
        shift 2
        ;;
      --version=*)
        VERSION="${1#--version=}"
        shift
        ;;
      --dir)
        [ "$#" -ge 2 ] || { err "--dir requires an argument"; exit 2; }
        INSTALL_DIR="$2"
        shift 2
        ;;
      --dir=*)
        INSTALL_DIR="${1#--dir=}"
        shift
        ;;
      --bin-dir)
        [ "$#" -ge 2 ] || { err "--bin-dir requires an argument"; exit 2; }
        BIN_DIR="$2"
        shift 2
        ;;
      --bin-dir=*)
        BIN_DIR="${1#--bin-dir=}"
        shift
        ;;
      --no-shim)
        NO_SHIM="1"
        shift
        ;;
      --verify-attestation)
        VERIFY_ATTESTATION="1"
        shift
        ;;
      --base-url)
        [ "$#" -ge 2 ] || { err "--base-url requires an argument"; exit 2; }
        BASE_URL="$2"
        shift 2
        ;;
      --base-url=*)
        BASE_URL="${1#--base-url=}"
        shift
        ;;
      --repo)
        [ "$#" -ge 2 ] || { err "--repo requires an argument"; exit 2; }
        REPO="$2"
        shift 2
        ;;
      --repo=*)
        REPO="${1#--repo=}"
        shift
        ;;
      -h|--help)
        usage
        exit 0
        ;;
      *)
        err "unknown option: $1"
        usage >&2
        exit 2
        ;;
    esac
  done
}

main() {
  parse_args "$@"

  NO_SHIM="$(parse_bool "$NO_SHIM" "SHIKI_NO_SHIM")"
  VERIFY_ATTESTATION="$(parse_bool "$VERIFY_ATTESTATION" "SHIKI_VERIFY_ATTESTATION")"

  command -v curl >/dev/null 2>&1 || die "curl is required to install Shiki"

  validate_repo "$REPO" || die "invalid --repo '${REPO}': expected owner/name"

  if [ -z "$BASE_URL" ]; then
    BASE_URL="https://github.com/${REPO}/releases"
  fi
  BASE_URL="${BASE_URL%/}"

  if [ -z "$INSTALL_DIR" ]; then
    if [ -z "${HOME:-}" ]; then
      die "HOME is unset; pass --dir explicitly"
    fi
    _data_home="${XDG_DATA_HOME:-$HOME/.local/share}"
    INSTALL_DIR="${_data_home}/shiki"
  fi
  INSTALL_DIR="$(abs_target_dir "$INSTALL_DIR")"

  if [ -z "$BIN_DIR" ]; then
    if [ -z "${HOME:-}" ]; then
      BIN_DIR="$INSTALL_DIR"
    else
      BIN_DIR="${HOME}/.local/bin"
    fi
  fi
  BIN_DIR="$(abs_target_dir "$BIN_DIR")"

  TARGET="$(detect_target)"

  RESOLVED_VERSION=""
  RESOLVED_TAG=""
  if [ "$VERSION" != "latest" ]; then
    validate_semver "$VERSION" || die "invalid version '${VERSION}': expected vX.Y.Z (for example v0.10.0) or 'latest'"
  fi

  _tmp_root="${TMPDIR:-/tmp}"
  _tmp_root="${_tmp_root%/}"
  TMP_DIR="$(mktemp -d "${_tmp_root}/shiki-install.XXXXXX")"
  chmod 700 "$TMP_DIR"

  prepare_curl_auth

  if [ "$VERSION" = "latest" ]; then
    resolve_latest_tag
  fi

  ARCHIVE_STEM="shiki-${RESOLVED_VERSION}-${TARGET}"
  ARCHIVE_NAME="${ARCHIVE_STEM}.zip"
  ARCHIVE_URL="${BASE_URL}/download/${RESOLVED_TAG}/${ARCHIVE_NAME}"
  CHECKSUMS_URL="${BASE_URL}/download/${RESOLVED_TAG}/SHA256SUMS.txt"

  say "Downloading Shiki ${RESOLVED_TAG} (${TARGET})..."
  curl_download "$CHECKSUMS_URL" "$TMP_DIR/SHA256SUMS.txt" \
    || die "failed to download SHA256SUMS.txt from ${CHECKSUMS_URL}"
  curl_download "$ARCHIVE_URL" "$TMP_DIR/$ARCHIVE_NAME" \
    || die "failed to download ${ARCHIVE_NAME} from ${ARCHIVE_URL}"

  EXPECTED_SHA="$(lookup_checksum "$TMP_DIR/SHA256SUMS.txt" "$ARCHIVE_NAME")"
  if [ -z "$EXPECTED_SHA" ]; then
    die "missing or ambiguous SHA-256 checksum entry for ${ARCHIVE_NAME} in SHA256SUMS.txt"
  fi
  ACTUAL_SHA="$(compute_sha256 "$TMP_DIR/$ARCHIVE_NAME")"
  if [ "$ACTUAL_SHA" != "$EXPECTED_SHA" ]; then
    die "SHA-256 mismatch for ${ARCHIVE_NAME}: expected ${EXPECTED_SHA}, got ${ACTUAL_SHA}"
  fi
  say "Verified SHA-256 checksum: ${ACTUAL_SHA}"

  if [ "$VERIFY_ATTESTATION" = "1" ]; then
    command -v gh >/dev/null 2>&1 \
      || die "--verify-attestation requested, but GitHub CLI (gh) was not found on PATH"
    say "Verifying GitHub Artifact Attestation for ${ARCHIVE_NAME}..."
    gh attestation verify "$TMP_DIR/$ARCHIVE_NAME" \
      --repo "$REPO" \
      --signer-workflow "${REPO}/.github/workflows/release.yml" \
      --source-ref "refs/tags/${RESOLVED_TAG}" \
      || die "GitHub Artifact Attestation verification failed for ${ARCHIVE_NAME}"
  fi

  extract_zip "$TMP_DIR/$ARCHIVE_NAME" "$TMP_DIR/extract"
  EXTRACT_ROOT="$TMP_DIR/extract/$ARCHIVE_STEM"
  if [ ! -d "$EXTRACT_ROOT" ] || [ ! -f "$EXTRACT_ROOT/shiki" ] || [ -L "$EXTRACT_ROOT/shiki" ] || [ ! -s "$EXTRACT_ROOT/shiki" ]; then
    die "extracted archive is missing executable binary ${ARCHIVE_STEM}/shiki"
  fi
  chmod 0755 "$EXTRACT_ROOT/shiki"

  # Stage on the same filesystem as INSTALL_DIR so the directory swap is atomic.
  INSTALL_PARENT="$(dirname "$INSTALL_DIR")"
  mkdir -p "$INSTALL_PARENT"
  STAGE_DIR="$(mktemp -d "${INSTALL_PARENT}/.shiki-install.XXXXXX")"
  chmod 755 "$STAGE_DIR"
  cp -Rp "$EXTRACT_ROOT/." "$STAGE_DIR/"
  chmod 0755 "$STAGE_DIR/shiki"
  [ -x "$STAGE_DIR/shiki" ] || die "staged shiki binary is not executable"

  if [ -e "$INSTALL_DIR" ] || [ -L "$INSTALL_DIR" ]; then
    BACKUP_PARENT="$(mktemp -d "${INSTALL_PARENT}/.shiki-backup.XXXXXX")"
    if ! mv "$INSTALL_DIR" "$BACKUP_PARENT/old"; then
      rm -rf "$BACKUP_PARENT" || true
      die "failed to move existing installation aside for atomic upgrade"
    fi
    if mv "$STAGE_DIR" "$INSTALL_DIR"; then
      STAGE_DIR=""
      rm -rf "$BACKUP_PARENT" || true
    else
      mv "$BACKUP_PARENT/old" "$INSTALL_DIR" || true
      rm -rf "$BACKUP_PARENT" || true
      die "failed to swap new Shiki installation into ${INSTALL_DIR} (restored previous installation)"
    fi
  else
    mv "$STAGE_DIR" "$INSTALL_DIR"
    STAGE_DIR=""
  fi

  ACTIVE_BIN_DIR="$INSTALL_DIR"
  if [ "$NO_SHIM" != "1" ] && [ "$BIN_DIR" != "$INSTALL_DIR" ]; then
    mkdir -p "$BIN_DIR"
    SHIM_TMP="$(mktemp "${BIN_DIR}/.shiki-shim.XXXXXX")"
    QUOTED_BIN="$(sh_quote "${INSTALL_DIR}/shiki")"
    {
      printf '#!/bin/sh\n'
      printf 'exec %s "$@"\n' "$QUOTED_BIN"
    } > "$SHIM_TMP"
    chmod 0755 "$SHIM_TMP"
    mv -f "$SHIM_TMP" "${BIN_DIR}/shiki"
    SHIM_TMP=""
    ACTIVE_BIN_DIR="$BIN_DIR"
  fi

  say ""
  say "Installed Shiki ${RESOLVED_TAG} to ${INSTALL_DIR}"
  if [ "$ACTIVE_BIN_DIR" != "$INSTALL_DIR" ]; then
    say "Command shim installed at ${ACTIVE_BIN_DIR}/shiki"
  fi

  case ":${PATH:-}:" in
    *":${ACTIVE_BIN_DIR}:"*)
      ;;
    *)
      say ""
      say "Add Shiki to your PATH by adding this line to your shell profile:"
      say "  export PATH=\"${ACTIVE_BIN_DIR}:\$PATH\""
      ;;
  esac

  if [ "$VERIFY_ATTESTATION" != "1" ]; then
    say ""
    say "Tip: to also verify GitHub Artifact Attestation (SLSA build provenance), re-run with --verify-attestation or use \`gh attestation verify\`."
  fi
}

main "$@"
