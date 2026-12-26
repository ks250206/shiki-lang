use super::*;
use crate::parallel::ArrayJob;

impl Vm<'_> {
    fn array_callback(&mut self, f: &Value, args: Vec<Value>, span: Span) -> Fallible<Value> {
        self.apply(f, args, span).map_err(|exit| match exit {
            Exit::Trap(d) => d,
            _ => unreachable!("checked closure"),
        })
    }

    #[cfg(target_family = "wasm")]
    pub(super) fn array_job(&mut self, op: &str, args: &[Value], span: Span) -> Fallible<Value> {
        let job = ArrayJob { op, args, span };
        job.serial(|a| self.array_callback(args.last().unwrap(), a, span))
    }

    #[cfg(not(target_family = "wasm"))]
    pub(super) fn array_job(&mut self, op: &str, args: &[Value], span: Span) -> Fallible<Value> {
        let job = ArrayJob { op, args, span };
        let f = args.last().unwrap();
        let types = self.types;
        let (globals, captures, policy, depth) =
            (self.globals, self.captures, self.policy, self.depth);
        let (measures, control, call_stack) = (
            self.measures.clone(),
            self.control.clone(),
            self.call_stack.clone(),
        );
        job.run(
            // Keep ordinary callbacks above reserve_stack's growth threshold.
            2 * crate::STACK_RESERVE + (16 << 20),
            // Tracked values index the recording thread's tape. Keep all
            // canonical leaves here, even when only a capture is tracked.
            self.fuel.is_none() && self.handlers.is_empty() && !crate::autodiff::active(),
            |range| {
                let mut out = std::io::sink();
                let mut vm = Vm {
                    globals,
                    types,
                    captures,
                    policy,
                    depth,
                    expr_depth: 0,
                    console: vec![],
                    capture_stderr: false,
                    handlers: vec![],
                    measures: measures.clone(),
                    control: control.clone(),
                    cells: None,
                    widgets: None,
                    out: &mut out,
                    numeric_cache: Default::default(),
                    constants: Default::default(),
                    resolved: Default::default(),
                    owners: Default::default(),
                    envs: Vec::new(),
                    fuel: None,
                    call_stack: call_stack.clone(),
                };
                job.leaves(range, |a| vm.array_callback(f, a, span))
            },
            |a| self.array_callback(f, a, span),
        )
    }
}
