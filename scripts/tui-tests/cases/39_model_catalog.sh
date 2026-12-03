#!/usr/bin/env bash
# A single engine binary lists, selects and runs account-only model IDs.
register_case tc_model_catalog

tc_model_catalog() {
  describe "Runtime model discovery in Classic and Next"
  if ! have_tmux; then _skip "tmux not installed"; return 0; fi
  if python3 -B "$HERE/model_catalog_journey.py" "$COVEN_BIN"; then
    _pass "Account model picks survive restart across the tested transports"
  else
    _fail "Account model selection and dispatch" "See the fixture assertion above."
  fi
}
