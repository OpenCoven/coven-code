#!/usr/bin/env bash
# shellcheck shell=bash
#
# Shutdown: Ctrl+C twice exits the TUI and returns the shell.
#
# Quitting must also give back the keyboard flags (#410). The kitty keyboard
# protocol keeps one flag stack per screen and the TUI pushes its flags on
# the alternate screen, so the pop has to be sent before leaving it. A pop
# sent afterwards lands on the main screen's stack: the alternate stack then
# keeps one entry per run, and the next full-screen program that sets no
# flags itself (`less`) gets every key as an escape code. tmux does not model
# per-screen keyboard stacks, so quit_restore_pty.py reads this from the bytes
# on a raw PTY, in Classic and Next.

register_case tc_quit
register_case tc_quit_keyboard_flags

tc_quit() {
  describe "Quit / shutdown"
  if ! have_tmux; then _skip "tmux not installed"; return 0; fi
  # The shell prints this only after the binary exits successfully. Split
  # both markers so neither can match the text of the command that prints it.
  TUI_LAUNCH_SUFFIX=" && printf '%s%s\n' __TUI_ EXITED__" tui_start || { tui_stop; return 0; }

  # The first press opens a two-second confirmation window.
  tui_keys C-c
  if ! wait_for "Press Ctrl+C again to exit" 2; then
    _fail "First Ctrl+C shows the quit confirmation within 2s" "$(tui_capture)"
    tui_stop; return 0
  fi
  tui_keys C-c

  if ! wait_for "__TUI_EXITED__"; then
    _fail "Ctrl+C twice returns control to the shell" "$(tui_capture)"
    tui_stop; return 0
  fi
  tui_type "printf '%s%s\n' __SHELL_ RESPONDED__"; tui_keys Enter
  if wait_for "__SHELL_RESPONDED__" 5; then
    _pass "Ctrl+C twice exits to the shell"
  else
    _fail "Ctrl+C twice exits to the shell" "$(tui_capture)"
  fi

  tui_stop
}

tc_quit_keyboard_flags() {
  describe "Quit pops the keyboard flags on the alternate screen"
  if ! command -v python3 >/dev/null 2>&1; then _skip "python3 not installed"; return 0; fi

  local line out rc fails_before="$TESTS_FAIL"
  out="$(python3 -B "${BASH_SOURCE[0]%/*}/../quit_restore_pty.py" "$COVEN_BIN" "$TUI_WIDTH" "$TUI_HEIGHT" 2>&1)"
  rc=$?
  while IFS= read -r line; do
    case "$line" in
      "ok "*) _pass "${line#ok }" ;;
      "FAIL "*" :: "*) line="${line#FAIL }"; _fail "${line%% :: *}" "${line#* :: }" ;;
      "FAIL "*) _fail "${line#FAIL }" ;;
    esac
  done <<<"$out"
  if ! grep -qE '^(ok|FAIL) ' <<<"$out"; then
    _fail "quit PTY driver reported checks" "$out"
  elif [ "$rc" -ne 0 ] && [ "$TESTS_FAIL" -eq "$fails_before" ]; then
    _fail "quit PTY driver exited $rc" "$out"
  fi
}
