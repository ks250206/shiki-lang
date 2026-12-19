use super::*;
use crate::parallel::ArrayJob;

impl Vm<'_> {
    fn array_callback(&mut self, f: &Value, args: Vec<Value>, span: Span) -> Fallible<Value> {
        self.apply(f, args, span).map_err(|exit| match exit {
            Exit::Trap(d) => d,
            _ => unreachable!("checked closure"),
        })
    }

    pub(super) fn array_job(&mut self, op: &str, args: &[Value], span: Span) -> Fallible<Value> {
        let job = ArrayJob { op, args, span };
        let f = args.last().unwrap();
        let (globals, captures, policy, depth) =
            (self.globals, self.captures, self.policy, self.depth);
        let (measures, control, call_stack) = (
            self.measures.clone(),
            self.control.clone(),
            self.call_stack.clone(),
        );
        job.run(
            16 << 20,
            || {},
            |range| {
                let mut out = std::io::sink();
                let mut vm = Vm {
                    globals,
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
