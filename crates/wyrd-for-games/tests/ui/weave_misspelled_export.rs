use wyrd::{weave, KnotKind, Pattern, SignalDomain};

fn room(pulse: &Pattern) {
    let _ = weave! {
        id: "misspelled-export";
        knots {
            source = KnotKind::signal_in(SignalDomain::Bool);
            sink = KnotKind::signal_out("out", SignalDomain::Bool);
        }
        patterns {
            timer = ("timer", pulse);
        }
        threads {
            source.out -> timer.inn("start");
            timer.out("active") -> sink.in;
        }
    };
}

fn main() {}
