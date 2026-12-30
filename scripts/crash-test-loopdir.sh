# shellcheck shell=bash disable=SC2034
# (SC2034: the loop_* variables are read by the scripts that source this.)
# scripts/crash-test-loopdir.sh: the crash test's per-prefix lock and the
# loop directory it owns on tmpfs (D-071 a, c; t_09bad2e3 review r1 B3).
# Sourced, never run, by scripts/crash-test.sh and by
# scripts/crash-test-loopdir-selftest.py, so the test runs this code. Needs
# flock(1) (util-linux). bash 3.2 or later: the lock is on fixed fd 9.
#
# loop_lock <root> <prefix> <who>: opens <root>/notele-crash-<prefix>.lock
#   on fd 9 and takes it with `flock -n`, held until loop_release or the
#   shell's exit; writes "crash-test.sh pid <pid> since <UTC>, <who>" into
#   it. Another holder: status 1, loop_error names it from the file; nothing
#   is deleted. A background child must be started with `9>&-`, or it holds
#   the lock as long as it lives.
# loop_clear_stale <dir>: with the lock held, removes <dir> only if it is a
#   directory the harness made: an `owner` marker naming crash-test.sh and
#   nothing but the harness's regular files (LOOP_FILES), or a real
#   directory with no entries at all (rmdir), which an interrupted
#   preparation can leave (review r4, B9). Anything else:
#   status 1, loop_error names the path, nothing is deleted. loop_stale is a
#   log line when a directory was removed, else empty.
# loop_make <dir>: makes <dir> (mode 700) and its owner marker, whose one
#   line is this run's token (pid, UTC start, 64 random bits); records the
#   directory's device:inode. From then on loop_dir_owned is <dir>. INT
#   and TERM are held from the mkdir until then and delivered after; if the
#   marker cannot be made, the directory this call made is removed.
# loop_release: removes loop_dir_owned only if it is still the directory
#   this shell made (t_09bad2e3 review r2, B6): a real directory, not a
#   symlink, of the recorded device:inode, whose owner marker is a regular
#   file holding this run's token. Otherwise it leaves whatever is there and
#   prints one line on stderr saying what it found. Either way it then
#   releases the lock. loop_release_note says what it did.

LOOP_FILES="owner clip-prores.mov remux.mov loop.mov loop.mov.tmp"
loop_lock_file="" loop_dir_owned="" loop_dir_id="" loop_token="" loop_error="" loop_stale="" loop_release_note="" loop_pending=""

# loop_ident <path>: the device:inode of <path> itself, not of a symlink's
# target (GNU or uutils `stat -c` on Linux; BSD `stat -f` elsewhere).
if stat -c %d / > /dev/null 2>&1; then
  loop_ident() { stat -c '%d:%i' -- "$1" 2> /dev/null; }
else
  loop_ident() { stat -f '%d:%i' -- "$1" 2> /dev/null; }
fi

loop_lock() {
  local lock="$1/notele-crash-$2.lock" who
  if ! { exec 9<> "$lock"; } 2> /dev/null; then
    loop_error="cannot open the lock file $lock"
    return 1
  fi
  if ! flock -n 9; then
    who=$(head -n 1 "$lock" 2> /dev/null || true)
    exec 9>&-
    loop_error="another crash test of prefix $2 holds $lock (${who:-the file does not say who}); nothing was deleted"
    return 1
  fi
  loop_lock_file=$lock
  printf 'crash-test.sh pid %s since %s, %s\n' "$$" "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$3" > "$lock"
}

loop_clear_stale() {
  local dir=$1 f n owner empty
  loop_stale=""
  [ -e "$dir" ] || [ -L "$dir" ] || return 0
  if [ -z "$loop_lock_file" ]; then
    loop_error="$dir is there and the lock is not held; nothing was deleted"
    return 1
  fi
  if [ -L "$dir" ] || [ ! -d "$dir" ]; then
    loop_error="$dir is there and is not a directory: not the harness's; nothing was deleted"
    return 1
  fi
  # A directory with no entries at all is what a preparation interrupted
  # between mkdir and its marker leaves (review r4, B9: a group signal can
  # end mkdir after it made the directory, before it says so). rmdir
  # refuses a directory that is not empty, so nothing can be lost here.
  empty=1
  for f in "$dir"/* "$dir"/.[!.]* "$dir"/..?*; do
    if [ -e "$f" ] || [ -L "$f" ]; then
      empty=0
      break
    fi
  done
  if [ "$empty" -eq 1 ] && rmdir "$dir" 2> /dev/null; then
    loop_stale="removed the empty $dir (an interrupted earlier preparation)"
    return 0
  fi
  # The marker's type first: a FIFO or a symlink is never read (review r2,
  # S6: reading a FIFO with no writer blocks).
  if [ -L "$dir/owner" ] || [ ! -f "$dir/owner" ]; then
    loop_error="$dir has no regular owner marker: not the harness's; nothing was deleted"
    return 1
  fi
  owner=$(head -n 1 "$dir/owner" 2> /dev/null || true)
  if [ "${owner#crash-test.sh }" = "$owner" ]; then
    loop_error="$dir has no crash-test.sh owner marker: not the harness's; nothing was deleted"
    return 1
  fi
  for f in "$dir"/* "$dir"/.[!.]* "$dir"/..?*; do
    [ -e "$f" ] || [ -L "$f" ] || continue
    n=${f##*/}
    case " $LOOP_FILES " in
      *" $n "*) ;;
      *) loop_error="$dir holds $n, which is not the harness's; nothing was deleted"; return 1 ;;
    esac
    if [ -L "$f" ] || [ ! -f "$f" ]; then
      loop_error="$dir/$n is not a regular file: not the harness's; nothing was deleted"
      return 1
    fi
  done
  for n in $LOOP_FILES; do
    rm -f "$dir/$n" || { loop_error="cannot remove $dir/$n"; return 1; }
  done
  rmdir "$dir" 2> /dev/null || { loop_error="cannot remove $dir"; return 1; }
  loop_stale="removed $dir, left by an earlier run ($owner)"
}

loop_make() {
  local saved rc=0
  # The token first, outside the window below (it runs od and date).
  loop_token="crash-test.sh pid $$ since $(date -u +%Y-%m-%dT%H:%M:%SZ) token $(od -An -N8 -tx8 /dev/urandom | tr -d ' \n')"
  # INT and TERM wait from the mkdir until the directory is this run's
  # (its device:inode, its marker, loop_dir_owned), so no signal finds a
  # directory the cleanup cannot recognise (review r3, B8); the caller's
  # traps come back afterwards and a signal that came meanwhile is sent
  # again, through them.
  saved=$(trap -p INT TERM)
  loop_pending=""
  trap 'loop_pending=INT' INT
  trap 'loop_pending=TERM' TERM
  if ! mkdir -m 700 "$1" 2> /dev/null; then
    loop_error="cannot make $1"
    rc=1
  else
    loop_dir_id=$(loop_ident "$1")
    if [ -z "$loop_dir_id" ] || ! printf '%s\n' "$loop_token" > "$1/owner"; then
      # Still empty but for a partial marker: this call's, so it goes.
      rm -f "$1/owner"
      rmdir "$1" 2> /dev/null
      loop_error="cannot mark $1 as this run's"
      rc=1
    else
      loop_dir_owned=$1
    fi
  fi
  trap - INT TERM
  eval "$saved"
  [ -z "$loop_pending" ] || kill -s "$loop_pending" $$
  return "$rc"
}

loop_release() {
  local d=$loop_dir_owned id first
  loop_release_note=""
  if [ -n "$d" ]; then
    if [ ! -e "$d" ] && [ ! -L "$d" ]; then
      loop_release_note="$d was gone already"
    elif [ -L "$d" ] || [ ! -d "$d" ]; then
      loop_release_note="$d is no longer the directory this run made (a symlink or a file stands there): left as it is"
    else
      id=$(loop_ident "$d")
      if [ "$id" != "$loop_dir_id" ]; then
        loop_release_note="$d is another directory now (device:inode ${id:-unknown}, this run made $loop_dir_id): left as it is"
      elif [ -L "$d/owner" ] || [ ! -f "$d/owner" ]; then
        loop_release_note="$d has no regular owner marker any more: left as it is"
      elif first=$(head -n 1 "$d/owner" 2> /dev/null); [ "$first" != "$loop_token" ]; then
        loop_release_note="$d's owner marker is not this run's: left as it is"
      elif rm -rf "$d" && [ ! -e "$d" ]; then
        loop_release_note="removed $d"
      else
        loop_release_note="could not remove $d"
      fi
    fi
    case "$loop_release_note" in
      removed*) ;;
      *) echo "crash-test: loop directory: $loop_release_note" >&2 ;;
    esac
  fi
  loop_dir_owned=""
  if [ -n "$loop_lock_file" ]; then
    flock -u 9 2> /dev/null || true
    exec 9>&-
    loop_lock_file=""
  fi
}
