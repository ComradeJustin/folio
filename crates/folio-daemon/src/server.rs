use std::{collections::HashSet, sync::mpsc};

use folio_core::DocId;
use folio_ipc::{
    ErrorKind, Event, WireError, codec,
    proto::{PROTOCOL_VERSION, Request, RequestFrame, Response, ServerFrame},
    transport::{self, Listener, Stream},
};
use futures::{SinkExt, StreamExt};
use tokio::sync::{broadcast, oneshot};

use crate::actor::{Broadcast, Command, ConnId, Scope};

pub(crate) async fn accept_loop(
    listener: Listener,
    commands: mpsc::Sender<Command>,
    events: broadcast::Sender<Broadcast>,
) {
    let mut next_conn: ConnId = 1;
    loop {
        match transport::accept(&listener).await {
            Ok(stream) => {
                let conn = next_conn;
                next_conn += 1;
                tokio::spawn(serve(stream, conn, commands.clone(), events.subscribe()));
            }
            Err(e) => {
                tracing::warn!(error = %e, "failed to accept a connection");
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        }
    }
}

/// One client connection: requests in, responses and events out, strictly in
/// order.
async fn serve(
    stream: Stream,
    conn: ConnId,
    commands: mpsc::Sender<Command>,
    mut events: broadcast::Receiver<Broadcast>,
) {
    let (read_half, write_half) = tokio::io::split(stream);
    let mut incoming = codec::reader(read_half);
    let mut outgoing = codec::writer(write_half);

    let mut actor: Option<String> = None;
    let mut open: HashSet<DocId> = HashSet::new();

    loop {
        tokio::select! {
            frame = incoming.next() => {
                let Some(Ok(bytes)) = frame else { break };
                let Ok(RequestFrame { id, body }) = codec::decode(&bytes) else {
                    tracing::warn!(conn, "undecodable request; closing connection");
                    break;
                };
                let result = match (body, &actor) {
                    (Request::Hello { client, .. }, _) => {
                        tracing::debug!(conn, client, "client connected");
                        actor = Some(client);
                        Ok(Response::Hello { protocol: PROTOCOL_VERSION })
                    }
                    (_, None) => Err(WireError::new(ErrorKind::Protocol, "the first request must be Hello")),
                    (Request::Close { doc }, _) => {
                        open.remove(&doc);
                        Ok(Response::Done)
                    }
                    (Request::SyncReload, _) => {
                        let (reply, response) = oneshot::channel();
                        let command = Command::SyncReload { commands: commands.clone(), reply };
                        if commands.send(command).is_err() {
                            break;
                        }
                        let Ok(result) = response.await else { break };
                        result
                    }
                    (request, Some(actor)) => {
                        let (reply, response) = oneshot::channel();
                        let command = Command::Request { conn, actor: actor.clone(), request, reply };
                        if commands.send(command).is_err() {
                            break;
                        }
                        // Waiting here, rather than racing against the event
                        // stream, is what guarantees that a note is marked
                        // open before any event that follows its `Opened`
                        // response is considered.
                        let Ok(result) = response.await else { break };
                        result
                    }
                };
                if let Ok(Response::Opened { doc, .. }) = &result {
                    open.insert(*doc);
                }
                let Ok(frame) = codec::encode(&ServerFrame::Response { id, result }) else { break };
                if outgoing.send(frame).await.is_err() {
                    break;
                }
            }
            event = events.recv() => {
                let frame = match event {
                    Ok(Broadcast { origin, .. }) if origin == Some(conn) => continue,
                    Ok(Broadcast { scope: Scope::Subscribers(doc), .. }) if !open.contains(&doc) => continue,
                    Ok(broadcast) => broadcast.frame,
                    // This connection was too slow and events were dropped.
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let Ok(frame) = codec::encode(&ServerFrame::Event(Event::Resync)) else { break };
                        frame
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                };
                if outgoing.send(frame).await.is_err() {
                    break;
                }
            }
        }
    }
    tracing::debug!(conn, "client disconnected");
}
