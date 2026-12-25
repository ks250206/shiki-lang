#!/bin/sh
# Official POSIX installer for the Shiki CLI (Linux x86_64/arm64 and macOS arm64).
#
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/ks250206/shiki-lang/main/install.sh | sh
#   curl -fsSL https://raw.githubusercontent.com/ks250206/shiki-lang/main/install.sh | sh -s -- --version vX.Y.Z
#
# Environment variables:
#   SHIKI_VERSION            Release tag (vX.Y.Z or X.Y.Z) or "latest" (default: latest)
#   SHIKI_INSTALL_DIR        Bundle install directory (default: ${XDG_DATA_HOME:-$HOME/.local/share}/shiki)
#   SHIKI_BIN_DIR            Executable shim directory (default: $HOME/.local/bin)
#   SHIKI_NO_SHIM            Set to 1/true to skip creating a shim in SHIKI_BIN_DIR
#   SHIKI_VERIFY_ATTESTATION Set to 1/true to require `gh attestation verify` before installing
#   SHIKI_RELEASE_BASE_URL   Override releases base URL (default: https://github.com/<repo>/releases)
#   SHIKI_REPO               Override GitHub repository (default: ks250206/shiki-lang)
#   GITHUB_TOKEN / GH_TOKEN  Optional token sent ONLY to https://github.com or https://api.github.com (port 443)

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

MANAGED_MARKER=".shiki-managed"
SHIM_MARKER="# shiki-installer-shim"

TMP_DIR=""
STAGE_DIR=""
SHIM_TMP=""
BACKUP_PARENT=""
SWAP_STATE="none"

usage() {
  cat <<'EOF'
Official Shiki CLI installer (Linux x86_64/arm64 and macOS arm64, no sudo required)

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
  --base-url <url>           Override release base URL (https:// or loopback http:// for local tests)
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

rollback_swap() {
  if [ "$SWAP_STATE" != "backed_up" ]; then
    return 0
  fi
  if [ -z "${BACKUP_PARENT:-}" ] || [ ! -e "${BACKUP_PARENT}/old" ]; then
    return 0
  fi
  if [ ! -e "$INSTALL_DIR" ] && [ ! -L "$INSTALL_DIR" ] && mv "${BACKUP_PARENT}/old" "$INSTALL_DIR" && [ -e "$INSTALL_DIR" ]; then
    SWAP_STATE="none"
    rm -rf "$BACKUP_PARENT" || true
    BACKUP_PARENT=""
    err "restored previous Shiki installation at ${INSTALL_DIR}"
  else
    err "CRITICAL: failed to roll back previous installation to ${INSTALL_DIR}; backup preserved at ${BACKUP_PARENT}/old"
  fi
}

cleanup() {
  if [ "$SWAP_STATE" = "backed_up" ]; then
    rollback_swap
  fi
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

validate_base_url() {
  _u="$1"
  if [ -z "$_u" ] || has_ctrl_newline "$_u"; then
    return 1
  fi
  case "$_u" in
    *[[:space:]]*)
      return 1
      ;;
    https://*)
      _rest="${_u#https://}"
      _auth="${_rest%%/*}"
      _auth="${_auth%%\?*}"
      _auth="${_auth%%\#*}"
      case "$_auth" in
        ""|*@*) return 1 ;;
      esac
      return 0
      ;;
    http://127.0.0.1|http://127.0.0.1/*|http://127.0.0.1:*|\
    http://localhost|http://localhost/*|http://localhost:*|\
    http://\[::1\]|http://\[::1\]/*|http://\[::1\]:*)
      return 0
      ;;
    *)
      return 1
      ;;
  esac
}

is_trusted_github_origin() {
  _u="$1"
  case "$_u" in
    https://*)
      _rest="${_u#https://}"
      _auth="${_rest%%/*}"
      _auth="${_auth%%\?*}"
      _auth="${_auth%%\#*}"
      case "$_auth" in
        *@*) return 1 ;;
      esac
      _lower="$(printf '%s' "$_auth" | tr 'A-Z' 'a-z')"
      case "$_lower" in
        github.com|github.com:443|api.github.com|api.github.com:443)
          return 0
          ;;
      esac
      return 1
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
        aarch64|arm64)
          printf '%s\n' "aarch64-unknown-linux-gnu"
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
  die "unsupported platform: ${_os} ${_arch}. Supported POSIX targets: Linux x86_64 (x86_64-unknown-linux-gnu), Linux arm64 (aarch64-unknown-linux-gnu), and macOS arm64 (aarch64-apple-darwin). On Windows x64, use install.ps1."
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
  _abs_dir="$(cd "$_dir" && pwd -P)"
  if [ "$_abs_dir" = "/" ]; then
    _candidate="/${_base}"
  else
    _candidate="${_abs_dir}/${_base}"
  fi
  # If the target directory itself already exists as a directory (not a symlink), resolve its physical path.
  if [ -d "$_candidate" ] && [ ! -L "$_candidate" ]; then
    (cd "$_candidate" && pwd -P)
  else
    printf '%s\n' "$_candidate"
  fi
}

phys_dir() {
  if [ -d "$1" ]; then
    (cd "$1" && pwd -P)
  else
    printf '%s\n' "$1"
  fi
}

same_physical_dir() {
  [ "$(phys_dir "$1")" = "$(phys_dir "$2")" ]
}

sh_quote() {
  printf "'%s'" "$(printf '%s' "$1" | sed "s/'/'\\\\''/g")"
}

prepare_curl_auth() {
  CURL_AUTH_CFG=""
  if [ -z "$TOKEN" ]; then
    return 0
  fi
  if ! is_trusted_github_origin "$BASE_URL"; then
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
  if [ -n "${CURL_AUTH_CFG:-}" ] && is_trusted_github_origin "$_url"; then
    curl -fsSL --retry 3 --retry-delay 2 -K "$CURL_AUTH_CFG" -o "$_dest" "$_url"
  else
    curl -fsSL --retry 3 --retry-delay 2 -o "$_dest" "$_url"
  fi
}

resolve_latest_tag() {
  _latest_url="${BASE_URL}/latest"
  if [ -n "${CURL_AUTH_CFG:-}" ] && is_trusted_github_origin "$_latest_url"; then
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
      pos = match(line, /[ \t]+/)
      if (pos <= 1) next
      digest = substr(line, 1, pos - 1)
      if (length(digest) != 64 || digest !~ /^[0-9a-fA-F]+$/) next
      rest = substr(line, pos + RLENGTH)
      if (substr(rest, 1, 1) == "*") {
        rest = substr(rest, 2)
      }
      if (rest == target) {
        count++
        found = tolower(digest)
      }
    }
    END {
      if (count == 1) {
        print found
      }
    }
  ' "$_sums_file"
}

validate_zip_archive() {
  _zip="$1"
  _stem="$2"
  if command -v python3 >/dev/null 2>&1; then
    python3 - "$_zip" "$_stem" <<'PY' || die "archive validation failed for ${_zip}"
import posixpath
import stat
import sys
import zipfile

zip_path, stem = sys.argv[1], sys.argv[2]
prefix = stem + "/"
seen = set()
has_binary = False

with zipfile.ZipFile(zip_path, "r") as zf:
    infos = zf.infolist()
    if not infos:
        sys.stderr.write("archive is empty\n")
        sys.exit(1)
    for info in infos:
        name = info.filename
        if "\\" in name or name.startswith("/") or "\x00" in name:
            sys.stderr.write(f"unsafe archive member path: {name!r}\n")
            sys.exit(1)
        parts = [p for p in name.split("/") if p]
        if not parts or ".." in parts or "." in parts:
            sys.stderr.write(f"archive member contains traversal component: {name!r}\n")
            sys.exit(1)
        if not (name == stem or name == prefix or name.startswith(prefix)):
            sys.stderr.write(f"unexpected archive root for member: {name!r} (expected {prefix!r})\n")
            sys.exit(1)
        norm = posixpath.normpath(name)
        if norm in seen:
            sys.stderr.write(f"duplicate archive member: {name!r}\n")
            sys.exit(1)
        seen.add(norm)
        mode = info.external_attr >> 16
        ftype = stat.S_IFMT(mode)
        if ftype == stat.S_IFLNK:
            sys.stderr.write(f"symlink entry rejected in archive: {name!r}\n")
            sys.exit(1)
        if ftype not in (0, stat.S_IFREG, stat.S_IFDIR):
            sys.stderr.write(f"special file entry rejected in archive: {name!r}\n")
            sys.exit(1)
        if name == prefix + "shiki":
            if info.is_dir() or info.file_size <= 0:
                sys.stderr.write("archive shiki entry is not a non-empty regular file\n")
                sys.exit(1)
            has_binary = True

if not has_binary:
    sys.stderr.write(f"archive missing expected binary {prefix}shiki\n")
    sys.exit(1)
PY
    return 0
  fi

  if command -v unzip >/dev/null 2>&1; then
    _names_file="$TMP_DIR/zip-names.txt"
    _meta_file="$TMP_DIR/zip-meta.txt"
    unzip -Z1 "$_zip" > "$_names_file" || die "failed to inspect ZIP entries with unzip -Z1"
    unzip -Z "$_zip" > "$_meta_file" || die "failed to inspect ZIP metadata with unzip -Z"

    # Reject symlinks or special device/fifo/socket entries in zipinfo permissions column.
    if awk '
      BEGIN { bad = 0 }
      {
        first = substr($0, 1, 1)
        if ((first == "l" || first == "b" || first == "c" || first == "p" || first == "s") \
            && substr($0, 2, 9) ~ /^[rwxstST-]+$/ \
            && substr($0, 11, 1) ~ /[ \t]/) {
          bad = 1
          exit 1
        }
      }
      END {
        if (bad) exit 1
      }
    ' "$_meta_file"; then
      :
    else
      die "archive contains disallowed symlink or special file entry"
    fi

    awk -v stem="$_stem" '
      BEGIN { prefix = stem "/"; found_bin = 0; total = 0; failed = 0 }
      {
        name = $0
        sub(/\r$/, "", name)
        if (name == "") next
        total++
        if (index(name, "\\") > 0 || substr(name, 1, 1) == "/") {
          print "unsafe archive member path: " name > "/dev/stderr"
          failed = 1
          exit 1
        }
        n = split(name, parts, "/")
        for (i = 1; i <= n; i++) {
          if (parts[i] == ".." || parts[i] == ".") {
            print "archive member traversal rejected: " name > "/dev/stderr"
            failed = 1
            exit 1
          }
        }
        if (name != stem && name != prefix && substr(name, 1, length(prefix)) != prefix) {
          print "unexpected archive root: " name > "/dev/stderr"
          failed = 1
          exit 1
        }
        norm = name
        sub(/\/+$/, "", norm)
        if (norm in seen) {
          print "duplicate archive member: " name > "/dev/stderr"
          failed = 1
          exit 1
        }
        seen[norm] = 1
        if (name == prefix "shiki") {
          found_bin = 1
        }
      }
      END {
        if (failed) exit 1
        if (total == 0 || found_bin != 1) {
          print "archive missing expected binary " prefix "shiki" > "/dev/stderr"
          exit 1
        }
      }
    ' "$_names_file" || die "archive member validation failed"
    return 0
  fi

  die "no ZIP inspection tool found (install unzip or python3)"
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

verify_extracted_tree() {
  _extract_dir="$1"
  _stem="$2"
  _root="${_extract_dir}/${_stem}"

  # Ensure only the single expected top-level directory exists.
  for _top in "$_extract_dir"/* "$_extract_dir"/.[!.]* "$_extract_dir"/..?*; do
    [ -e "$_top" ] || [ -L "$_top" ] || continue
    if [ "$_top" != "$_root" ]; then
      die "unexpected top-level entry in extracted archive: $(basename "$_top")"
    fi
  done

  if [ ! -d "$_root" ] || [ -L "$_root" ]; then
    die "extracted archive missing expected root directory ${_stem}"
  fi

  # Defense-in-depth: reject any symlink or non-regular/non-dir entry anywhere in the extracted tree.
  _bad_entry="$(find "$_root" \( -type l -o \( ! -type f ! -type d \) \) -print 2>/dev/null | head -n 1 || true)"
  if [ -n "$_bad_entry" ]; then
    die "disallowed symlink or special file found in extracted archive: ${_bad_entry}"
  fi

  if [ ! -f "$_root/shiki" ] || [ -L "$_root/shiki" ] || [ ! -s "$_root/shiki" ]; then
    die "extracted archive is missing executable binary ${_stem}/shiki"
  fi
}

verify_install_dir_ownership() {
  _dest="$1"
  if [ ! -e "$_dest" ] && [ ! -L "$_dest" ]; then
    return 0
  fi
  if [ -L "$_dest" ] || [ ! -d "$_dest" ]; then
    die "refusing to overwrite existing non-directory or symlink at ${_dest}"
  fi
  # Allow empty directory.
  if [ -z "$(ls -A "$_dest")" ]; then
    return 0
  fi
  # Allow managed Shiki bundle.
  if [ -f "${_dest}/${MANAGED_MARKER}" ] && [ ! -L "${_dest}/${MANAGED_MARKER}" ]; then
    return 0
  fi
  # Allow recognizable legacy/manually-extracted Shiki release bundle.
  if [ -d "${_dest}/lib/shiki" ] && { [ -f "${_dest}/shiki" ] || [ -f "${_dest}/bin/shiki" ]; }; then
    return 0
  fi
  die "refusing to overwrite non-empty directory '${_dest}' that does not look like a managed Shiki installation (missing '${MANAGED_MARKER}' or Shiki bundle layout). Choose an empty directory or remove it manually."
}

verify_shim_ownership() {
  _shim="$1"
  if [ ! -e "$_shim" ] && [ ! -L "$_shim" ]; then
    return 0
  fi
  if [ -L "$_shim" ] || [ ! -f "$_shim" ]; then
    die "refusing to overwrite existing symlink or directory at shim path '${_shim}'"
  fi
  if grep -Fq "$SHIM_MARKER" "$_shim" 2>/dev/null; then
    return 0
  fi
  # Also recognize v1 shim written without the comment marker.
  if head -n 2 "$_shim" 2>/dev/null | grep -Fq "exec '" && head -n 2 "$_shim" 2>/dev/null | grep -Fq "/shiki'"; then
    return 0
  fi
  die "refusing to overwrite existing unmanaged file at '${_shim}'. Remove it or pass --bin-dir / --no-shim."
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
  validate_base_url "$BASE_URL" || die "invalid --base-url '${BASE_URL}': expected https:// URL (or http://127.0.0.1 / http://localhost for local testing)"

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

  verify_install_dir_ownership "$INSTALL_DIR"
  if [ "$NO_SHIM" != "1" ] && ! same_physical_dir "$INSTALL_DIR" "$BIN_DIR"; then
    verify_shim_ownership "${BIN_DIR}/shiki"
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

  validate_zip_archive "$TMP_DIR/$ARCHIVE_NAME" "$ARCHIVE_STEM"
  extract_zip "$TMP_DIR/$ARCHIVE_NAME" "$TMP_DIR/extract"
  verify_extracted_tree "$TMP_DIR/extract" "$ARCHIVE_STEM"
  EXTRACT_ROOT="$TMP_DIR/extract/$ARCHIVE_STEM"
  chmod 0755 "$EXTRACT_ROOT/shiki"

  # Stage on the same filesystem as INSTALL_DIR so the directory swap is atomic.
  INSTALL_PARENT="$(dirname "$INSTALL_DIR")"
  mkdir -p "$INSTALL_PARENT"
  STAGE_DIR="$(mktemp -d "${INSTALL_PARENT}/.shiki-install.XXXXXX")"
  chmod 755 "$STAGE_DIR"
  cp -Rp "$EXTRACT_ROOT/." "$STAGE_DIR/"
  chmod 0755 "$STAGE_DIR/shiki"
  [ -x "$STAGE_DIR/shiki" ] || die "staged shiki binary is not executable"
  {
    printf 'schema=1\n'
    printf 'version=%s\n' "$RESOLVED_VERSION"
    printf 'target=%s\n' "$TARGET"
  } > "${STAGE_DIR}/${MANAGED_MARKER}"

  # Re-verify ownership right before swapping.
  verify_install_dir_ownership "$INSTALL_DIR"

  if [ -e "$INSTALL_DIR" ]; then
    BACKUP_PARENT="$(mktemp -d "${INSTALL_PARENT}/.shiki-backup.XXXXXX")"
    if ! mv "$INSTALL_DIR" "${BACKUP_PARENT}/old"; then
      rm -rf "$BACKUP_PARENT" || true
      BACKUP_PARENT=""
      die "failed to move existing installation aside for atomic upgrade"
    fi
    SWAP_STATE="backed_up"

    if mv "$STAGE_DIR" "$INSTALL_DIR" \
      && [ -d "$INSTALL_DIR" ] \
      && [ -x "${INSTALL_DIR}/shiki" ] \
      && [ -f "${INSTALL_DIR}/${MANAGED_MARKER}" ]; then
      STAGE_DIR=""
      SWAP_STATE="swapped"
      rm -rf "$BACKUP_PARENT" || true
      BACKUP_PARENT=""
    else
      rollback_swap
      die "failed to swap new Shiki installation into ${INSTALL_DIR}"
    fi
  else
    mv "$STAGE_DIR" "$INSTALL_DIR"
    STAGE_DIR=""
    SWAP_STATE="swapped"
  fi

  ACTIVE_BIN_DIR="$INSTALL_DIR"
  if [ "$NO_SHIM" != "1" ] && ! same_physical_dir "$INSTALL_DIR" "$BIN_DIR"; then
    mkdir -p "$BIN_DIR"
    verify_shim_ownership "${BIN_DIR}/shiki"
    SHIM_TMP="$(mktemp "${BIN_DIR}/.shiki-shim.XXXXXX")"
    QUOTED_BIN="$(sh_quote "${INSTALL_DIR}/shiki")"
    {
      printf '#!/bin/sh\n'
      printf '%s\n' "$SHIM_MARKER"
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
      QUOTED_PATH_DIR="$(sh_quote "$ACTIVE_BIN_DIR")"
      say ""
      say "Add Shiki to your PATH by adding this line to your shell profile:"
      say "  export PATH=${QUOTED_PATH_DIR}:\"\$PATH\""
      ;;
  esac

  if [ "$VERIFY_ATTESTATION" != "1" ]; then
    say ""
    say "Tip: to also verify GitHub Artifact Attestation (SLSA build provenance), re-run with --verify-attestation or use \`gh attestation verify\`."
  fi
}

main "$@"
