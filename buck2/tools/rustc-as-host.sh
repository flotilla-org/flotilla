#!/bin/bash
# rustc as Cargo sees it for buck2/unit-graphs.sh, reporting $RUSTC_AS_HOST as
# the host triple, so that a graph built without --target is that platform's
# own: its build scripts and proc macros, and the build-dependencies they
# resolve under cfg(...), are the platform's, as Buck builds and runs them
# there. Only for --unit-graph: nothing is compiled.
case " $* " in
  *" -vV "*)
    rustc "$@" | sed "s/^host: .*/host: $RUSTC_AS_HOST/"
    exit "${PIPESTATUS[0]}" ;;
  *" --print"*)
    case " $* " in *" --target"*) ;; *) exec rustc "$@" --target "$RUSTC_AS_HOST" ;; esac ;;
esac
exec rustc "$@"
