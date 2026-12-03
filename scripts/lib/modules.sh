#!/usr/bin/env bash
# Module selection for the Swarog monolith installers (bash 4.2+, no cargo).
#
#   scripts/lib/modules.sh [--profile <name> | --modules a,b,c] [--cargo-toml <path>]
#
# Run directly it prints "features=<cargo feature string>" and
# "modules=<base and selected modules>". Sourced it defines swarog_modules_load,
# swarog_select, swarog_module_set and swarog_has_module.
#
# The graph is the [features] section of cmd/server/Cargo.toml in the format its
# header defines (one "name = [...]" per line, a "# desc:" line above each
# profile, the "# base:" line before the section); cargo resolves the same
# lines at build time, so this reader never holds a copy of the graph.

SWAROG_MODULES_LIB_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

_swarog_err() { echo "${SWAROG_INSTALLER:-modules}: $*" >&2; }

_swarog_in() {
  local needle="$1" item
  shift
  for item in "$@"; do
    [ "$item" = "$needle" ] && return 0
  done
  return 1
}

# swarog_modules_load [cargo-toml]: parses the base line and [features] into
# SWAROG_BASE, SWAROG_PROFILES, SWAROG_MODULE_FEATURES (declaration order),
# SWAROG_FEATURE_DEPS[name] (feature names, dep: entries dropped),
# SWAROG_PROFILE_DESC[profile] and SWAROG_DEFAULT_FEATURES; "default" is
# neither a profile nor a module. Any line in [features] outside the format is
# an error, so a format drift fails loudly.
swarog_modules_load() {
  local toml="${1:-$SWAROG_MODULES_LIB_DIR/../../cmd/server/Cargo.toml}"
  [ -r "$toml" ] || { _swarog_err "cannot read $toml"; return 1; }
  SWAROG_BASE=()
  SWAROG_PROFILES=()
  SWAROG_MODULE_FEATURES=()
  SWAROG_DEFAULT_FEATURES=""
  unset SWAROG_FEATURE_DEPS SWAROG_PROFILE_DESC
  declare -gA SWAROG_FEATURE_DEPS=()
  declare -gA SWAROG_PROFILE_DESC=()
  local re_feature='^([a-z0-9_-]+) = \[(.*)\]$'
  local re_item='^"([a-z0-9_:-]+)"$'
  local line lineno=0 in_features=0 base_lines=0 have_default=0 desc="" desc_line=0
  local name items part item deps rest
  local -a parts
  while IFS= read -r line || [ -n "$line" ]; do
    lineno=$((lineno + 1))
    line="${line%$'\r'}"
    if [ "$in_features" = 0 ]; then
      case "$line" in
        '# base:'*)
          base_lines=$((base_lines + 1))
          rest="${line#'# base:'}"
          rest="${rest// /}"
          IFS=',' read -ra SWAROG_BASE <<<"$rest"
          ;;
        '[features]') in_features=1 ;;
      esac
      continue
    fi
    case "$line" in
      '['*) break ;;
      '') ;;
      '# desc: '*)
        [ -z "$desc" ] || { _swarog_err "$toml:$desc_line: '# desc:' not followed by a profile feature"; return 1; }
        desc="${line#'# desc: '}"
        desc_line="$lineno"
        ;;
      *)
        if ! [[ "$line" =~ $re_feature ]]; then
          _swarog_err "$toml:$lineno: line not in the [features] format: $line"
          return 1
        fi
        name="${BASH_REMATCH[1]}"
        items="${BASH_REMATCH[2]}"
        deps=""
        if [ -n "$items" ]; then
          IFS=',' read -ra parts <<<"$items"
          for part in "${parts[@]}"; do
            part="${part# }"
            if ! [[ "$part" =~ $re_item ]]; then
              _swarog_err "$toml:$lineno: entry $part is not a quoted name"
              return 1
            fi
            item="${BASH_REMATCH[1]}"
            case "$item" in
              dep:*) ;;
              *) deps="$deps $item" ;;
            esac
          done
        fi
        deps="${deps# }"
        if [ -n "${SWAROG_FEATURE_DEPS[$name]+set}" ] || { [ "$name" = default ] && [ "$have_default" = 1 ]; }; then
          _swarog_err "$toml:$lineno: feature $name defined twice"
          return 1
        fi
        case "$name" in
          default)
            [ -z "$desc" ] || { _swarog_err "$toml:$desc_line: '# desc:' above default"; return 1; }
            have_default=1
            SWAROG_DEFAULT_FEATURES="${deps// /,}"
            ;;
          profile-*)
            [ -n "$desc" ] || { _swarog_err "$toml:$lineno: profile $name has no '# desc:' line above it"; return 1; }
            SWAROG_PROFILES+=("$name")
            SWAROG_PROFILE_DESC[$name]="$desc"
            SWAROG_FEATURE_DEPS[$name]="$deps"
            ;;
          *)
            [ -z "$desc" ] || { _swarog_err "$toml:$desc_line: '# desc:' above $name, which is not a profile"; return 1; }
            SWAROG_MODULE_FEATURES+=("$name")
            SWAROG_FEATURE_DEPS[$name]="$deps"
            ;;
        esac
        desc=""
        ;;
    esac
  done <"$toml"
  [ -z "$desc" ] || { _swarog_err "$toml:$desc_line: '# desc:' not followed by a profile feature"; return 1; }
  [ "$in_features" = 1 ] || { _swarog_err "$toml: no [features] section"; return 1; }
  [ "$base_lines" = 1 ] || { _swarog_err "$toml: expected one '# base:' line, found $base_lines"; return 1; }
  [ "${#SWAROG_BASE[@]}" -gt 0 ] || { _swarog_err "$toml: the '# base:' line is empty"; return 1; }
  [ "${#SWAROG_PROFILES[@]}" -gt 0 ] || { _swarog_err "$toml: no profile-* feature"; return 1; }
  [ "$have_default" = 1 ] || { _swarog_err "$toml: no default feature"; return 1; }
  for name in "${!SWAROG_FEATURE_DEPS[@]}"; do
    if _swarog_in "$name" "${SWAROG_BASE[@]}"; then
      _swarog_err "$toml: feature $name is also a base module"
      return 1
    fi
    for item in ${SWAROG_FEATURE_DEPS[$name]}; do
      [ -n "${SWAROG_FEATURE_DEPS[$item]+set}" ] || { _swarog_err "$toml: feature $name enables unknown feature $item"; return 1; }
    done
  done
  for item in ${SWAROG_DEFAULT_FEATURES//,/ }; do
    [ -n "${SWAROG_FEATURE_DEPS[$item]+set}" ] || { _swarog_err "$toml: default enables unknown feature $item"; return 1; }
  done
}

_swarog_valid_names() {
  _swarog_err "profiles: ${SWAROG_PROFILES[*]}"
  _swarog_err "modules: ${SWAROG_MODULE_FEATURES[*]} (always built: ${SWAROG_BASE[*]})"
}

# _swarog_closure OUTVAR names...: the module features (declaration order) that
# the given profiles, module features and base names enable through the
# feature graph. A malformed or unknown name is an error that lists the valid
# ones.
_swarog_closure() {
  local _swarog_out="$1" name dep changed=1 result=""
  shift
  local -A seen=()
  for name in "$@"; do
    [ -n "$name" ] || continue
    if ! [[ "$name" =~ ^[a-z0-9_-]+$ ]]; then
      _swarog_err "'$name' is not a profile or module name"
      _swarog_valid_names
      return 1
    fi
    if _swarog_in "$name" "${SWAROG_BASE[@]}"; then
      continue
    fi
    if [ -z "${SWAROG_FEATURE_DEPS[$name]+set}" ]; then
      _swarog_err "unknown profile or module '$name'"
      _swarog_valid_names
      return 1
    fi
    seen[$name]=1
  done
  # Bash before 4.4 treats an empty array as unset under set -u.
  while [ "$changed" = 1 ] && [ "${#seen[@]}" -gt 0 ]; do
    changed=0
    for name in "${!seen[@]}"; do
      for dep in ${SWAROG_FEATURE_DEPS[$name]}; do
        if [ -z "${seen[$dep]+set}" ]; then
          seen[$dep]=1
          changed=1
        fi
      done
    done
  done
  for name in "${SWAROG_MODULE_FEATURES[@]}"; do
    if [ -n "${seen[$name]+set}" ]; then
      result="$result $name"
    fi
  done
  printf -v "$_swarog_out" '%s' "${result# }"
}

# swarog_module_set OUTVAR features: the base modules plus every module the
# cargo feature string (comma separated, may be empty) enables, space separated.
swarog_module_set() {
  local _swarog_ms_features
  local -a _swarog_ms_names=()
  IFS=',' read -ra _swarog_ms_names <<<"$2"
  _swarog_closure _swarog_ms_features ${_swarog_ms_names[@]+"${_swarog_ms_names[@]}"} || return 1
  printf -v "$1" '%s' "${SWAROG_BASE[*]}${_swarog_ms_features:+ $_swarog_ms_features}"
}

# swarog_has_module name: whether name is in SWAROG_MODULES.
swarog_has_module() {
  _swarog_in "$1" "${SWAROG_MODULES[@]}"
}

_swarog_set_selection() {
  local set
  swarog_module_set set "$1" || return 1
  SWAROG_FEATURES="$1"
  read -ra SWAROG_MODULES <<<"$set"
}

_swarog_interactive() {
  local i n answer profile picks="" closure="" pulled mark entry
  local -a toggled=() numbers
  echo "Profiles:" >&2
  for i in "${!SWAROG_PROFILES[@]}"; do
    printf '  %d) %s: %s\n' "$((i + 1))" "${SWAROG_PROFILES[$i]}" "${SWAROG_PROFILE_DESC[${SWAROG_PROFILES[$i]}]}" >&2
  done
  while :; do
    read -rp "Profile number [1]: " answer || return 1
    answer="${answer:-1}"
    if [[ "$answer" =~ ^[0-9]+$ ]] && [ "$answer" -ge 1 ] && [ "$answer" -le "${#SWAROG_PROFILES[@]}" ]; then
      break
    fi
    echo "Enter a number from 1 to ${#SWAROG_PROFILES[@]}." >&2
  done
  profile="${SWAROG_PROFILES[$((answer - 1))]}"
  _swarog_set_selection "$profile" || return 1
  read -rp "Customize the module list? [y/N] " answer || return 1
  case "$answer" in
    y|Y|yes)
      _swarog_closure picks "$profile" || return 1
      for entry in "${SWAROG_MODULE_FEATURES[@]}"; do
        # shellcheck disable=SC2086
        if _swarog_in "$entry" $picks; then toggled+=(1); else toggled+=(0); fi
      done
      while :; do
        picks=""
        for i in "${!SWAROG_MODULE_FEATURES[@]}"; do
          if [ "${toggled[$i]}" = 1 ]; then picks="$picks ${SWAROG_MODULE_FEATURES[$i]}"; fi
        done
        # shellcheck disable=SC2086
        _swarog_closure closure $picks || return 1
        echo "Modules ([x] picked, [+] pulled in by a pick; always built: ${SWAROG_BASE[*]}):" >&2
        for i in "${!SWAROG_MODULE_FEATURES[@]}"; do
          entry="${SWAROG_MODULE_FEATURES[$i]}"
          # shellcheck disable=SC2086
          if [ "${toggled[$i]}" = 1 ]; then mark=x
          elif _swarog_in "$entry" $closure; then mark=+
          else mark=' '
          fi
          _swarog_closure pulled "$entry" || return 1
          pulled=" $pulled "
          pulled="${pulled/ $entry / }"
          pulled="${pulled# }"
          pulled="${pulled% }"
          printf '  %2d) [%s] %s%s\n' "$((i + 1))" "$mark" "$entry" "${pulled:+  (pulls in: $pulled)}" >&2
        done
        read -rp "Numbers to toggle (space separated), empty to finish: " answer || return 1
        [ -n "$answer" ] || break
        read -ra numbers <<<"$answer"
        for n in "${numbers[@]}"; do
          if [[ "$n" =~ ^[0-9]+$ ]] && [ "$n" -ge 1 ] && [ "$n" -le "${#SWAROG_MODULE_FEATURES[@]}" ]; then
            toggled[n - 1]=$((1 - toggled[n - 1]))
          else
            echo "Ignored '$n': not a number from 1 to ${#SWAROG_MODULE_FEATURES[@]}." >&2
          fi
        done
      done
      _swarog_set_selection "${closure// /,}" || return 1
      ;;
  esac
  echo "Build features: ${SWAROG_FEATURES:-(base only)}" >&2
  echo "Modules: ${SWAROG_MODULES[*]}" >&2
  read -rp "Proceed? [Y/n] " answer || return 1
  case "$answer" in
    n|N|no) _swarog_err "aborted"; return 1 ;;
  esac
}

# swarog_select [--profile <name>] [--modules a,b,c] [--recorded <features>]:
# sets SWAROG_FEATURES (the cargo feature string) and SWAROG_MODULES (base plus
# selected modules). Order: --profile, --modules, --recorded (the selection an
# existing env file records), interactive when stdin is a TTY, else the
# Cargo.toml default.
swarog_select() {
  local profile="" modules="" recorded="" have_modules=0 have_recorded=0 picks
  local -a names=()
  while [ $# -gt 0 ]; do
    case "$1" in
      --profile) [ $# -ge 2 ] || { _swarog_err "--profile needs a name"; return 1; }; profile="$2"; shift ;;
      --modules) [ $# -ge 2 ] || { _swarog_err "--modules needs a list"; return 1; }; modules="$2"; have_modules=1; shift ;;
      --recorded) [ $# -ge 2 ] || { _swarog_err "--recorded needs a value"; return 1; }; recorded="$2"; have_recorded=1; shift ;;
      *) _swarog_err "swarog_select: unknown argument $1"; return 1 ;;
    esac
    shift
  done
  if [ -n "$profile" ] && [ "$have_modules" = 1 ]; then
    _swarog_err "--profile and --modules are exclusive"
    return 1
  fi
  if [ -n "$profile" ]; then
    if ! _swarog_in "$profile" "${SWAROG_PROFILES[@]}"; then
      _swarog_err "unknown profile '$profile'"
      _swarog_valid_names
      return 1
    fi
    _swarog_set_selection "$profile"
  elif [ "$have_modules" = 1 ]; then
    IFS=',' read -ra names <<<"$modules"
    for picks in ${names[@]+"${names[@]}"}; do
      if _swarog_in "$picks" "${SWAROG_PROFILES[@]}"; then
        _swarog_err "'$picks' is a profile: pass it with --profile"
        return 1
      fi
    done
    _swarog_closure picks ${names[@]+"${names[@]}"} || return 1
    _swarog_set_selection "${picks// /,}"
  elif [ "$have_recorded" = 1 ]; then
    _swarog_set_selection "$recorded"
  elif [ -t 0 ]; then
    _swarog_interactive
  else
    _swarog_set_selection "$SWAROG_DEFAULT_FEATURES"
  fi
}

if [ "${BASH_SOURCE[0]}" = "$0" ]; then
  set -euo pipefail
  SWAROG_INSTALLER="${SWAROG_INSTALLER:-modules.sh}"
  toml=""
  select_args=()
  while [ $# -gt 0 ]; do
    case "$1" in
      --cargo-toml) [ $# -ge 2 ] || { _swarog_err "--cargo-toml needs a path"; exit 2; }; toml="$2"; shift ;;
      --profile|--modules) [ $# -ge 2 ] || { _swarog_err "$1 needs a value"; exit 2; }; select_args+=("$1" "$2"); shift ;;
      -h|--help) sed -n '2,8p' "$0" | sed 's/^# \{0,1\}//' >&2; exit 2 ;;
      *) _swarog_err "unknown option $1"; exit 2 ;;
    esac
    shift
  done
  swarog_modules_load "$toml"
  swarog_select ${select_args[@]+"${select_args[@]}"}
  echo "features=$SWAROG_FEATURES"
  echo "modules=${SWAROG_MODULES[*]}"
fi
