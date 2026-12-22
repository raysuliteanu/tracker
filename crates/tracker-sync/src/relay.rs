//! Typed protocol calls over a `Transport`, with strict decoding.

use serde::{Serialize, de::DeserializeOwned};
use tracker_proto::{Error, SessionToken, from_json};

use crate::{Method, Request, SyncError, Transport};

pub(crate) struct Relay<'a, T: ?Sized> {
    pub transport: &'a T,
}

impl<T: Transport + ?Sized> Relay<'_, T> {
    pub fn get<R: DeserializeOwned>(
        &self,
        path: &str,
        token: Option<&SessionToken>,
    ) -> Result<R, SyncError> {
        self.call(Method::Get, path, None, token)
    }

    pub fn post<B: Serialize, R: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
        token: Option<&SessionToken>,
    ) -> Result<R, SyncError> {
        let body = serde_json::to_vec(body).map_err(|error| {
            SyncError::InvalidResponse(format!("cannot encode a request: {error}"))
        })?;
        self.call(Method::Post, path, Some(body), token)
    }

    #[cfg(feature = "sharing")]
    pub fn put<B: Serialize, R: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
        token: Option<&SessionToken>,
    ) -> Result<R, SyncError> {
        let body = serde_json::to_vec(body).map_err(|error| {
            SyncError::InvalidResponse(format!("cannot encode a request: {error}"))
        })?;
        self.call(Method::Put, path, Some(body), token)
    }

    #[cfg(feature = "sharing")]
    pub fn delete<R: DeserializeOwned>(
        &self,
        path: &str,
        token: Option<&SessionToken>,
    ) -> Result<R, SyncError> {
        self.call(Method::Delete, path, None, token)
    }

    fn call<R: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
        token: Option<&SessionToken>,
    ) -> Result<R, SyncError> {
        let response = self.transport.send(Request {
            method,
            path: path.to_owned(),
            body,
            token,
        })?;
        if response.status == 200 {
            return from_json(&response.body)
                .map_err(|error| SyncError::InvalidResponse(error.to_string()));
        }
        let error: Error = from_json(&response.body).map_err(|_| {
            SyncError::InvalidResponse(format!(
                "status {} without a protocol error",
                response.status
            ))
        })?;
        Err(SyncError::Rejected {
            status: response.status,
            code: error.code,
            index: error.index,
            retry_after: response.retry_after,
            request_id: response.request_id,
        })
    }
}
