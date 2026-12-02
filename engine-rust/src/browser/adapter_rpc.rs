use super::*;

impl Adapter {
    pub fn call(
        &mut self,
        operation: &str,
        fields: Map<String, Value>,
        budget: Duration,
    ) -> io::Result<Value> {
        let phase = match operation {
            "hello" => Some(NativePhase::BrowserHello),
            "open" => Some(NativePhase::BrowserOpen),
            "cookies-read" => Some(NativePhase::BrowserCookiesRead),
            "close" => Some(NativePhase::BrowserClose),
            _ => None,
        };
        let started = std::time::Instant::now();
        let result = self.call_inner(operation, fields, budget);
        if let (Some(log), Some(phase)) = (&self.log, phase) {
            log.timing(phase, started.elapsed());
        }
        result
    }
    fn call_inner(
        &mut self,
        operation: &str,
        fields: Map<String, Value>,
        budget: Duration,
    ) -> io::Result<Value> {
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or_else(|| io::Error::other("Browser adapter request sequence exhausted"))?;
        let bytes = request_bytes(operation, fields, self.sequence)?;
        let deadline = std::time::Instant::now()
            .checked_add(budget)
            .ok_or_else(|| io::Error::other("Browser adapter request budget is invalid"))?;
        let (done, written) = mpsc::sync_channel(1);
        let input = self
            .input
            .as_ref()
            .ok_or_else(|| io::Error::other("Browser adapter input is closed"))?;
        if self.session.child_mut()?.try_wait()?.is_some() {
            self.leader_exited.store(true, Ordering::Release);
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Browser adapter exited before accepting the request",
            ));
        }
        input
            .try_send(PendingWrite {
                bytes,
                answer: done,
            })
            .map_err(|_| io::Error::other("Browser adapter writer is unavailable"))?;
        // A cooperative close may publish its last reply immediately before
        // exiting. Keep its original frame-drain deadline; known death before
        // the close request above still fails promptly without spending it.
        let wait_policy = (
            operation != "close",
            matches!(operation, "hello" | "open" | "navigate"),
        );
        receive_before(
            &written,
            &mut self.session,
            deadline,
            wait_policy,
            &self.leader_exited,
            RpcWait::Write,
        )?;
        let value = receive_before(
            self.output
                .as_ref()
                .ok_or_else(|| io::Error::other("Browser adapter output is closed"))?,
            &mut self.session,
            deadline,
            wait_policy,
            &self.leader_exited,
            RpcWait::Reply,
        )?;
        if value["protocol"].as_u64() != Some(PROTOCOL)
            || value["id"].as_u64() != Some(self.sequence)
            || !value["ok"].is_boolean()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Browser adapter response envelope is invalid",
            ));
        }
        if value["ok"] != true {
            if value["error"]["kind"] == "sdk-cleanup" {
                return Err(io::Error::other(
                    "Browser SDK operation failed; SDK cleanup failed; inspect the sanitized adapter log",
                ));
            }
            if value["error"]["kind"] == "identity-migration" {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Stored Camoufox identity is incompatible with the selected runtime; inspect it with profiles identity show, then explicitly regenerate it with profiles identity regenerate before launching",
                ));
            }
            return Err(io::Error::other(
                "Browser SDK operation failed; inspect the sanitized adapter log",
            ));
        }
        value.get("result").cloned().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "Browser adapter result missing")
        })
    }
}
