//! State-change stream decoding with per-line/frame bounds and no renderer
//! socket. The bounded worker queue reports overflow as a disconnect.
use czlmail_core::mail_push::MAX_EVENT_BYTES;
use std::{io::{self,BufRead,BufReader,Read},sync::{Arc,atomic::{AtomicBool,Ordering},mpsc},thread};

const FRAME_QUEUE:usize=16;
pub enum StreamFrame {Data(Vec<u8>),Unauthorized}
pub struct MailEventStream {
    pub serial:u64,pub receiver:mpsc::Receiver<StreamFrame>,closed:Arc<AtomicBool>,
}
impl MailEventStream {
    pub fn spawn(serial:u64,source:impl Read+Send+'static)->io::Result<Self> {
        let closed=Arc::new(AtomicBool::new(false));
        let stop=closed.clone();
        let (sender,receiver)=mpsc::sync_channel(FRAME_QUEUE);
        thread::Builder::new().name("czlmail-eventsource".to_owned()).spawn(move || {
            let mut socket=BufReader::new(source);
            while !stop.load(Ordering::Acquire) {
                match read_frame(&mut socket) {
                    Ok(Some(frame)) if !stop.load(Ordering::Acquire)=>{
                        if sender.try_send(StreamFrame::Data(frame)).is_err() { break; }
                    }
                    Err(e) if e.kind()==io::ErrorKind::PermissionDenied=>{
                        let _=sender.try_send(StreamFrame::Unauthorized);
                        break;
                    }
                    _=>break,
                }
            }
        })?;
        Ok(Self {serial,receiver,closed})
    }
}
impl Drop for MailEventStream {
    fn drop(&mut self) { self.closed.store(true,Ordering::Release); }
}
fn read_frame(input:&mut impl BufRead)->io::Result<Option<Vec<u8>>> {
    let mut data=vec![];
    let mut event=None;
    loop {
        let Some(line)=bounded_line(input)? else { return Ok(None); };
        if line.is_empty() {
            if !data.is_empty() && event.as_deref().is_none_or(|kind| matches!(kind,"state"|"message")) {
                if data.last()==Some(&b'\n') { data.pop(); }
                return Ok(Some(data));
            }
            data.clear(); event=None; continue;
        }
        let text=std::str::from_utf8(&line).map_err(|_| io::ErrorKind::InvalidData)?;
        let (name,value)=text.split_once(':').unwrap_or((text,""));
        let value=value.strip_prefix(' ').unwrap_or(value);
        match name {
            "data"=>{
                if data.len().saturating_add(value.len()).saturating_add(1)>MAX_EVENT_BYTES {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                data.extend_from_slice(value.as_bytes()); data.push(b'\n');
            }
            "event"=>event=Some(value.to_owned()),
            _=>(), // ping/comments/retry/lastEventId do not advance a cursor
        }
    }
}
fn bounded_line(input:&mut impl BufRead)->io::Result<Option<Vec<u8>>> {
    let mut line=vec![];
    loop {
        let available=input.fill_buf()?;
        if available.is_empty() { return Ok(None); }
        let at=available.iter().position(|b| *b==b'\n');
        let n=at.map_or(available.len(),|i| i+1);
        if line.len().saturating_add(n)>MAX_EVENT_BYTES { return Err(io::ErrorKind::InvalidData.into()); }
        line.extend_from_slice(&available[..n]);
        input.consume(n);
        if at.is_some() {
            line.pop();
            if line.last()==Some(&b'\r') { line.pop(); }
            return Ok(Some(line));
        }
    }
}
