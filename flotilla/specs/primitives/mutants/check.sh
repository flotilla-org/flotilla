#!/usr/bin/env bash
# Each isolated mutation must produce a safety counterexample, never a tool error.
set -euo pipefail
server=()
if [ -n "${QUINT_SERVER_ENDPOINT:-}" ]; then
  server=(--server-endpoint "$QUINT_SERVER_ENDPOINT")
fi
# Expanded typed compositions exceed the JVM's default parser stack.
export JVM_ARGS="${JVM_ARGS:--Xmx3g -Xss16m}"
cd "$(dirname "$0")/.."
jar=${APALACHE_JAR:-$HOME/.quint/apalache-dist-0.62.1/apalache/lib/apalache.jar}
mkdir -p build
run=$(mktemp -d "$PWD/build/mutants.XXXXXX")
for mutant in activity_unchanged expiry_without_watermark duplicate_turn bind_without_drain hand_over_before_end end_before_receipt promise_resettled host_overbooked queue_bypassed lease_retained undeliverable_with_receipt give_up_ignores_cause give_up_counts_past_success deliver_while_submitted deliver_while_duty_holds deliver_while_uncovered owner_retracts_submitted answer_any_message expire_over_reply reassign_to_unknown_seat seat_under_unknown_parent declare_unknown_owner admit_unknown_owner seat_name_reused retire_seat_holding_work add_seat_past_cap declare_to_retired_seat promise_id_reused replacement_past_limit retired_retires_again yes_outlives_push older_try_answered sent_back_stays_submitted kept_promise_dropped close_while_owed abandon_leaves_submitted ask_after_close kept_on_one_condition decision_unmarked dropped_promise_decided; do
  case "$mutant" in
    activity_unchanged) scenario=agent_activity ;;
    expiry_without_watermark) scenario=message_race ;;
    duplicate_turn|bind_without_drain|undeliverable_with_receipt) scenario=inbox_delivery ;;
    hand_over_before_end|end_before_receipt) scenario=crew_handover ;;
    promise_resettled|deliver_while_submitted|deliver_while_duty_holds|deliver_while_uncovered|owner_retracts_submitted|reassign_to_unknown_seat|seat_under_unknown_parent|declare_unknown_owner|admit_unknown_owner|seat_name_reused|retire_seat_holding_work|add_seat_past_cap|declare_to_retired_seat|promise_id_reused|replacement_past_limit|retired_retires_again) scenario=convoy_deliver ;;
    answer_any_message|expire_over_reply) scenario=reply_exchange ;;
    older_try_answered) scenario=promise_tries ;;
    yes_outlives_push|sent_back_stays_submitted|kept_promise_dropped|close_while_owed|abandon_leaves_submitted|ask_after_close|kept_on_one_condition|decision_unmarked|dropped_promise_decided) scenario=promise_closing ;;
    give_up_ignores_cause|give_up_counts_past_success) scenario=machine_edges ;;
    *) scenario=admission_placement ;;
  esac
  destination="$run/$mutant"
  mkdir -p "$destination"
  cp -R machines world scenarios "$destination/"
  patch -s -d "$destination" -p1 < "mutants/$mutant.patch"
  # Quint's diagnostics go to the log; show them rather than exit with no output.
  status=0
  quint compile ${server[@]+"${server[@]}"} "$destination/scenarios/$scenario.qnt" --target tlaplus --invariant safety > "$destination/compile.log" 2>&1 || status=$?
  if [ "$status" -ne 0 ]; then
    echo "quint compile failed for mutant $mutant (exit $status):" >&2
    tail -n 80 "$destination/compile.log" >&2
    exit "$status"
  fi
  awk '/^-+ MODULE/{found=1} found' "$destination/compile.log" > "$destination/$scenario.tla"
  printf 'INIT q_init\nNEXT q_step\nINVARIANT q_inv\nVIEW view\n' > "$destination/$scenario.cfg"
  if java -Xmx2g -Xss512k -XX:+UseParallelGC -cp "$jar" tlc2.TLC -deadlock -workers "${TLC_WORKERS:-4}" \
      -metadir "$destination/states" -config "$destination/$scenario.cfg" "$destination/$scenario.tla" > "$destination/tlc.log" 2>&1; then
    echo "mutant survived: $mutant" >&2; exit 1
  fi
  grep -q 'Invariant.*violated' "$destination/tlc.log" || { cat "$destination/tlc.log"; exit 1; }
  echo "caught: $mutant"
done
printf 'Mutation evidence: %s\n' "$run"
