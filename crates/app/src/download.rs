//! Downloads images over https. Nothing is stored on disk, no cookies are kept,
//! and large or slow downloads are given up.

use std::cell::RefCell;
use std::collections::HashMap;

use block2::DynBlock;
use dispatch2::MainThreadBound;
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, define_class, msg_send};
use objc2_foundation::{
    NSData, NSError, NSHTTPURLResponse, NSOperationQueue, NSString, NSURL, NSURLRequest, NSURLResponse, NSURLSession,
    NSURLSessionConfiguration, NSURLSessionDataDelegate, NSURLSessionDataTask, NSURLSessionDelegate,
    NSURLSessionResponseDisposition, NSURLSessionTask, NSURLSessionTaskDelegate,
};

const MAX_BYTES: usize = 20 << 20;
const MAX_SECONDS: f64 = 15.0;

/// Stops all downloads when dropped.
pub struct Downloads(Retained<NSURLSession>, Retained<Receiver>);

struct State {
    running: RefCell<HashMap<usize, (String, Vec<u8>)>>,
    on_done: Box<dyn Fn(String, Option<Vec<u8>>)>,
}

impl Downloads {
    /// `on_done` gets each address with its data, or `None` if it failed.
    pub fn new(mtm: MainThreadMarker, on_done: impl Fn(String, Option<Vec<u8>>) + 'static) -> Self {
        let configuration = NSURLSessionConfiguration::ephemeralSessionConfiguration();
        configuration.setTimeoutIntervalForRequest(MAX_SECONDS);
        configuration.setTimeoutIntervalForResource(MAX_SECONDS);
        configuration.setURLCache(None);
        configuration.setHTTPCookieStorage(None);
        let state = State { running: RefCell::default(), on_done: Box::new(on_done) };
        let receiver = Receiver::alloc().set_ivars(MainThreadBound::new(state, mtm));
        let receiver: Retained<Receiver> = unsafe { msg_send![super(receiver), init] };
        let session = unsafe {
            NSURLSession::sessionWithConfiguration_delegate_delegateQueue(
                &configuration,
                Some(ProtocolObject::from_ref(&*receiver)),
                Some(&NSOperationQueue::mainQueue()),
            )
        };
        Self(session, receiver)
    }

    /// Returns whether the download started.
    pub fn start(&self, url: &str) -> bool {
        let Some(address) = NSURL::URLWithString(&NSString::from_str(url)).filter(|u| is_https(u)) else { return false };
        let task = self.0.dataTaskWithURL(&address);
        self.1.state().running.borrow_mut().insert(task.taskIdentifier(), (url.to_owned(), Vec::new()));
        task.resume();
        true
    }
}

impl Drop for Downloads {
    fn drop(&mut self) {
        self.0.invalidateAndCancel();
    }
}

fn is_https(url: &NSURL) -> bool {
    url.scheme().is_some_and(|s| s.to_string().eq_ignore_ascii_case("https"))
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "PeekabyteDownloads"]
    #[ivars = MainThreadBound<State>]
    struct Receiver;

    unsafe impl NSObjectProtocol for Receiver {}
    unsafe impl NSURLSessionDelegate for Receiver {}

    unsafe impl NSURLSessionTaskDelegate for Receiver {
        /// A redirect must not lead away from https.
        #[unsafe(method(URLSession:task:willPerformHTTPRedirection:newRequest:completionHandler:))]
        fn redirected(
            &self,
            _: &NSURLSession,
            _: &NSURLSessionTask,
            _: &NSHTTPURLResponse,
            request: &NSURLRequest,
            answer: &DynBlock<dyn Fn(*mut NSURLRequest)>,
        ) {
            let allowed = request.URL().is_some_and(|u| is_https(&u));
            answer.call((if allowed { std::ptr::from_ref(request).cast_mut() } else { std::ptr::null_mut() },));
        }

        #[unsafe(method(URLSession:task:didCompleteWithError:))]
        fn completed(&self, _: &NSURLSession, task: &NSURLSessionTask, error: Option<&NSError>) {
            let done = self.state().running.borrow_mut().remove(&task.taskIdentifier());
            if let Some((url, bytes)) = done {
                (self.state().on_done)(url, Some(bytes).filter(|b| error.is_none() && !b.is_empty()));
            }
        }
    }

    unsafe impl NSURLSessionDataDelegate for Receiver {
        #[unsafe(method(URLSession:dataTask:didReceiveResponse:completionHandler:))]
        fn responded(
            &self,
            _: &NSURLSession,
            _: &NSURLSessionDataTask,
            response: &NSURLResponse,
            answer: &DynBlock<dyn Fn(NSURLSessionResponseDisposition)>,
        ) {
            let status = response.downcast_ref::<NSHTTPURLResponse>().map_or(0, |r| r.statusCode());
            let allowed = status == 200 && response.expectedContentLength() <= MAX_BYTES as i64;
            answer.call((if allowed { NSURLSessionResponseDisposition::Allow } else { NSURLSessionResponseDisposition::Cancel },));
        }

        #[unsafe(method(URLSession:dataTask:didReceiveData:))]
        fn received(&self, _: &NSURLSession, task: &NSURLSessionDataTask, data: &NSData) {
            let mut running = self.state().running.borrow_mut();
            let Some((_, bytes)) = running.get_mut(&task.taskIdentifier()) else { return };
            if bytes.len() + data.length() > MAX_BYTES {
                return task.cancel();
            }
            bytes.extend_from_slice(&data.to_vec());
        }
    }
);

impl Receiver {
    fn state(&self) -> &State {
        self.ivars().get(MainThreadMarker::new().expect("the session calls back on the main queue"))
    }
}
