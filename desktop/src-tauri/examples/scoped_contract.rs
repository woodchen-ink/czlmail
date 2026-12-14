//! Test-only process exercising the same typed dispatch as the desktop host.
use czlmail_preview::{Preview, Request};
use serde_json::{Value, json};
use std::io::{self, BufRead};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let host = Preview::synthetic()?;
    for line in io::stdin().lock().lines() {
        let result = match serde_json::from_str::<Request>(&line?) {
            Ok(
                req @ (Request::SearchEmailsScoped(..)
                | Request::GetSessionStatus(..)
                | Request::ListAccounts(..)
                | Request::GetEmail(..)
            | Request::IsSenderTrusted(..)
            | Request::ListEmails(..)
                | Request::ThreadEmails(..)
                | Request::LatestInThread(..)
                | Request::FetchBody(..)
                | Request::MarkRead(..)
                | Request::ListMailboxes(..)
                | Request::ListUnified(..)
                | Request::ReportPageLoad(..)
                | Request::ReportPageLeave(..)),
            ) => match host.dispatch(req) {
                Ok(value) => json!({"value":value}),
                Err(err) => json!({"error":err.to_string()}),
            },
            _ => json!({"error":"1001 invalid offline fixture request"}),
        };
        println!("{}", serde_json::to_string::<Value>(&result)?);
    }
    Ok(())
}
