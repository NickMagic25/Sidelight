//! Questions the background work puts to the person at the window (revoking a certificate at Apple's limit, an app
//! installed from another Apple ID). The work waits for the answer.
use std::cell::Cell;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant, SystemTime};

use rust_i18n::t;
use sidelight_core::AtTheLimit;
use sidelight_core::developer::qh::certs::Cert;
use sidelight_store::AccountStore;

/// A question shown over the window, and where its answer goes: yes or no, or one of `choices` picked.
#[derive(Debug, Clone)]
pub struct ConfirmationRequest {
    pub title: String,
    pub message: String,
    /// Rows to pick one from (each a name and a line below it); none for a plain yes or no.
    pub choices: Vec<(String, String)>,
    /// The row picked so far.
    pub chosen: Option<usize>,
    /// What its yes button says, when not Continue.
    pub yes: Option<String>,
    /// When it came into view.
    shown: Option<Instant>,
    answer: mpsc::Sender<Option<usize>>,
}

impl ConfirmationRequest {
    pub fn new(title: &str, message: &str) -> (Self, mpsc::Receiver<Option<usize>>) {
        Self::with_choices(title, message, Vec::new())
    }

    pub fn with_choices(
        title: &str,
        message: &str,
        choices: Vec<(String, String)>,
    ) -> (Self, mpsc::Receiver<Option<usize>>) {
        let (answer, answered) = mpsc::channel();
        let request = Self {
            title: title.to_string(),
            message: message.to_string(),
            choices,
            chosen: None,
            yes: None,
            shown: None,
            answer,
        };
        (request, answered)
    }

    /// Continue (the row picked, or 0 for a plain yes; a list with none picked counts as Cancel) or Cancel; dropped
    /// quietly if nobody waits.
    pub fn respond(&self, accepted: bool) {
        let plain = self.choices.is_empty().then_some(0);
        let _ = self
            .answer
            .send(accepted.then_some(self.chosen.or(plain)).flatten());
    }
}

/// Another question for the window; the first of `waiting` is the one in view.
pub fn asked(
    waiting: &mut VecDeque<ConfirmationRequest>,
    question: ConfirmationRequest,
    now: Instant,
) {
    waiting.push_back(question);
    waiting[0].shown.get_or_insert(now);
}

/// After every message: the first of `waiting` is in view, or (`seen` false) behind another box until that closes.
pub fn in_view(waiting: &mut VecDeque<ConfirmationRequest>, seen: bool, now: Instant) {
    if let Some(question) = waiting.front_mut() {
        question.shown = seen.then(|| question.shown.unwrap_or(now));
    }
}

/// A yes this soon after its question came into view is the end of a double press on what was there before.
const TOO_SOON: Duration = Duration::from_millis(600);

/// The question in view is answered, and the next comes into view.
pub fn answered(waiting: &mut VecDeque<ConfirmationRequest>, yes: bool, now: Instant) {
    let shown = waiting.front().and_then(|q| q.shown);
    if yes && shown.is_some_and(|shown| now - shown < TOO_SOON) {
        return;
    }
    if let Some(question) = waiting.pop_front() {
        question.respond(yes);
    }
    if let Some(next) = waiting.front_mut() {
        next.shown = Some(now);
    }
}

/// Asked from any thread, taken by the window's listener.
struct Questions {
    ask: mpsc::Sender<ConfirmationRequest>,
    waiting: Mutex<mpsc::Receiver<ConfirmationRequest>>,
}

fn questions() -> &'static Questions {
    static QUESTIONS: OnceLock<Questions> = OnceLock::new();
    QUESTIONS.get_or_init(|| {
        let (ask, waiting) = mpsc::channel();
        Questions {
            ask,
            waiting: Mutex::new(waiting),
        }
    })
}

/// Asks and waits; no answer counts as no.
pub fn ask(title: &str, message: &str) -> bool {
    choose(title, message, Vec::new()).is_some()
}

/// `ask`, with `yes` on the button in place of Continue.
pub fn ask_to(title: &str, message: &str, yes: &str) -> bool {
    put(title, message, Vec::new(), Some(yes.into())).is_some()
}

/// Asks for one of `choices` and waits; Cancel, or no answer, gives none.
pub fn choose(title: &str, message: &str, choices: Vec<(String, String)>) -> Option<usize> {
    put(title, message, choices, None)
}

fn put(
    title: &str,
    message: &str,
    choices: Vec<(String, String)>,
    yes: Option<String>,
) -> Option<usize> {
    if let Ok(met) = NOBODY.try_with(Arc::clone) {
        met.store(true, Ordering::Relaxed);
        return None;
    }
    if let Ok(page) = PAGE.try_with(Arc::clone) {
        return page.ask(title, message, !choices.is_empty());
    }
    let (mut request, answered) = ConfirmationRequest::with_choices(title, message, choices);
    request.yes = yes;
    questions().ask.send(request).ok()?;
    let asked = Instant::now();
    let answer = answered.recv().ok().flatten();
    WAITED.set(WAITED.get() + asked.elapsed());
    answer
}

tokio::task_local! {
    /// Set for the work of an install from the phone: its questions go to the page, never the window.
    static PAGE: Arc<OnPage>;
    /// Set for an automatic update, which nobody may be watching: every question is no at once, and noted.
    static NOBODY: Arc<AtomicBool>;
}

thread_local! {
    /// How long, in all, this thread has waited for answers in the window.
    static WAITED: Cell<Duration> = const { Cell::new(Duration::ZERO) };
}

/// `work`'s outcome, or none once it has gone on for `limit`, not counting the time its questions waited for an answer
/// (the thread waits with them): a yes given late still counts.
pub async fn limited<F: Future>(limit: Duration, work: F) -> Option<F::Output> {
    let mut work = std::pin::pin!(work);
    let (mut left, mut counted) = (limit, WAITED.get());
    loop {
        if let Ok(outcome) = tokio::time::timeout(left, &mut work).await {
            return Some(outcome);
        }
        left = WAITED.get().saturating_sub(counted);
        if left.is_zero() {
            return None;
        }
        counted += left;
    }
}

/// Runs `work` with every question answered no at once; says whether one was met.
pub async fn unattended<F: Future>(work: F) -> (F::Output, bool) {
    let met = Arc::new(AtomicBool::new(false));
    let output = NOBODY.scope(met.clone(), work).await;
    (output, met.load(Ordering::Relaxed))
}

/// Whether this is an automatic update's work.
pub fn is_unattended() -> bool {
    NOBODY.try_with(|_| ()).is_ok()
}

/// A yes or no left unanswered on the page counts as no after this.
const UNANSWERED: Duration = if cfg!(test) {
    Duration::from_secs(2)
} else {
    Duration::from_secs(600)
};

/// The questions of an install from the phone, put to the page.
#[derive(Default)]
pub struct OnPage {
    /// The question waiting: its number, title, words and answer.
    waiting: Mutex<Option<(u64, String, String, mpsc::Sender<bool>)>>,
    asked: AtomicU64,
    /// A list to pick from was met: it isn't shown on the phone, so the install stopped there.
    pub list_met: AtomicBool,
    /// The page answered no to a question, which ends the install.
    pub said_no: AtomicBool,
}

impl OnPage {
    /// Runs `work` with its questions put to this page.
    pub async fn around<F: Future>(self: &Arc<Self>, work: F) -> F::Output {
        PAGE.scope(self.clone(), work).await
    }

    /// The question waiting, if any.
    pub fn question(&self) -> Option<(u64, String, String)> {
        let waiting = self.waiting.lock().unwrap();
        let (number, title, words, _) = waiting.as_ref()?;
        Some((*number, title.clone(), words.clone()))
    }

    /// The page's answer to question `number`; false if it isn't the one waiting.
    pub fn answer(&self, number: u64, yes: bool) -> bool {
        let mut waiting = self.waiting.lock().unwrap(); // held while sending: see `ask`
        match waiting.take_if(|(waits, ..)| *waits == number) {
            Some((.., answer)) => {
                self.said_no.fetch_or(!yes, Ordering::Relaxed);
                answer.send(yes).is_ok()
            }
            None => false,
        }
    }

    fn ask(&self, title: &str, message: &str, list: bool) -> Option<usize> {
        if list {
            self.list_met.store(true, Ordering::Relaxed);
            return None;
        }
        let (answer, answered) = mpsc::channel();
        let number = self.asked.fetch_add(1, Ordering::Relaxed) + 1;
        *self.waiting.lock().unwrap() = Some((number, title.into(), message.into(), answer));
        let yes = answered.recv_timeout(UNANSWERED).unwrap_or_else(|_| {
            // Out of time, unless an answer was sent meanwhile.
            let unanswered = self.waiting.lock().unwrap().take().is_some();
            !unanswered && answered.try_recv() == Ok(true)
        });
        yes.then_some(0)
    }
}

/// The next question for the window, waiting until one is asked.
pub fn next_question() -> Option<ConfirmationRequest> {
    questions().waiting.lock().ok()?.recv().ok()
}

/// The question before Sidelight revokes one of its own certificates, which runs out at `ends`.
pub fn message(ends: SystemTime) -> String {
    message_in(ends, &rust_i18n::locale())
}

pub fn message_in(ends: SystemTime, lang: &str) -> String {
    let date = crate::screen::remote::date_with_year(ends.into(), lang);
    t!("cert_reset_message", locale = lang, ends = date).to_string()
}

/// Other tools' certificates as rows to pick from: who made each, and when (without its content, when it runs out).
pub fn rows(certs: &[Cert], lang: &str) -> Vec<(String, String)> {
    let date = |at: SystemTime| crate::screen::remote::date_with_year(at.into(), lang);
    let row = |cert: &Cert| {
        let name = match &cert.machine_name {
            Some(name) => name.clone(),
            None => t!("cert_choose_no_name", locale = lang).to_string(),
        };
        let below = match cert.made_on() {
            Some(made) => t!("cert_choose_made", locale = lang, made = date(made)),
            None => t!(
                "cert_choose_ends",
                locale = lang,
                ends = date(cert.expiration_date.into())
            ),
        };
        (name, below.to_string())
    };
    certs.iter().map(row).collect()
}

/// The window's questions at Apple's limit on certificates, and the Auto Refresh list told of a new one.
pub struct Asked<'a> {
    /// The settings file with the Auto Refresh list.
    settings: &'a Path,
    /// The Apple ID the certificate is for.
    account: &'a str,
    /// Also given each question's words, for the progress page while it waits.
    pub show: Option<&'a dyn Fn(String)>,
    /// The person said no to one.
    pub cancelled: bool,
}

impl<'a> Asked<'a> {
    pub fn new(settings: &'a Path, account: &'a str) -> Self {
        Self {
            settings,
            account,
            show: None,
            cancelled: false,
        }
    }

    fn show(&self, words: String) {
        if let Some(show) = self.show {
            show(words);
        }
    }
}

impl AtTheLimit for Asked<'_> {
    fn made_new(&mut self, team_id: &str) {
        let marked = AccountStore::change(self.settings, |s| {
            s.mark_resign_owed_sync(self.account, team_id)
        });
        if let Err(e) = marked {
            log::error!("Couldn't note that a team's apps need signing again: {e}");
        }
    }

    fn revoke_own(&mut self, cert: &Cert) -> bool {
        let message = message(cert.expiration_date.into());
        log::warn!("{message}");
        self.show(message.clone());
        let yes = ask(&t!("cert_reset_title"), &message);
        self.cancelled |= !yes;
        yes
    }

    fn revoke_other(&mut self, certs: &[Cert]) -> Option<usize> {
        let title = t!("cert_choose_title").to_string();
        self.show(title.clone());
        let rows = rows(certs, &rust_i18n::locale());
        let picked = choose(&title, &t!("cert_choose_message"), rows);
        self.cancelled |= picked.is_none();
        picked
    }
}

#[cfg(test)]
mod tests {
    use sidelight_core::developer::qh::certs::CertsResponse;

    use super::*;

    /// Its button can open under the pointer: the second press of a double press isn't a yes.
    #[test]
    fn a_yes_counts_only_once_the_question_has_been_seen() {
        let (first, first_answer) = ConfirmationRequest::new("Uninstall A?", "");
        let (second, second_answer) = ConfirmationRequest::new("Uninstall B?", "");
        let (mut waiting, start) = (VecDeque::new(), Instant::now());
        let at = |ms| start + Duration::from_millis(ms);
        asked(&mut waiting, first, at(0));
        asked(&mut waiting, second, at(0));

        answered(&mut waiting, true, at(500));
        assert!(first_answer.try_recv().is_err() && waiting.len() == 2);
        answered(&mut waiting, true, at(700));
        assert_eq!(first_answer.try_recv(), Ok(Some(0)));

        // The next has only now come into view, however long it waited.
        answered(&mut waiting, true, at(1200));
        assert!(second_answer.try_recv().is_err());
        answered(&mut waiting, false, at(1250));
        assert_eq!(second_answer.try_recv(), Ok(None), "a no counts at once");
        assert!(waiting.is_empty());

        // One asked behind another box comes into view as that closes.
        let (third, third_answer) = ConfirmationRequest::new("Uninstall C?", "");
        asked(&mut waiting, third, at(2000));
        in_view(&mut waiting, false, at(2000));
        in_view(&mut waiting, true, at(9000));
        in_view(&mut waiting, true, at(9400));
        answered(&mut waiting, true, at(9500));
        assert!(third_answer.try_recv().is_err());
        answered(&mut waiting, true, at(9700));
        assert_eq!(third_answer.try_recv(), Ok(Some(0)));
    }

    /// Questions during a phone install go to its page: a yes or no waits for the page's answer and counts as no
    /// when none comes; a list is never asked anywhere; nothing reaches the window.
    #[test]
    fn a_phone_installs_questions_go_to_its_page_and_unanswered_are_no() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let page = Arc::new(OnPage::default());
        let window = questions().waiting.lock().unwrap();
        // Asked anywhere else, it would wait for an answer that never comes: a failure, not a hang.
        let (said, unanswered) = std::sync::mpsc::channel();
        let asking = page.clone();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Runtime::new().unwrap();
            let _ = said.send(rt.block_on(asking.around(async { ask("Revoke?", "Words") })));
        });
        let unanswered = unanswered.recv_timeout(std::time::Duration::from_secs(5));
        assert_eq!(unanswered, Ok(false), "the question didn't go to the page");
        assert!(page.question().is_none() && !page.answer(1, true));
        assert!(!page.said_no.load(Ordering::Relaxed), "nobody answered");
        let rows = vec![("Mac".to_string(), "Made today".to_string())];
        let picked = rt.block_on(page.around(async { choose("Pick", "Words", rows) }));
        assert_eq!(picked, None);
        assert!(page.list_met.load(Ordering::Relaxed));
        for yes in [true, false] {
            let answering = page.clone();
            let asked = std::thread::spawn(move || {
                while answering.question().is_none() {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                let (number, title, _) = answering.question().unwrap();
                assert_eq!(title, "Keep?");
                // A tap meant for another question (a quick second tap) answers nothing.
                assert!(!answering.answer(number + 1, true));
                assert!(answering.question().is_some());
                answering.answer(number, yes)
            });
            let said = rt.block_on(page.around(async { ask("Keep?", "Words") }));
            assert!(asked.join().unwrap());
            assert_eq!(said, yes);
            assert_eq!(page.said_no.load(Ordering::Relaxed), !yes);
        }
        assert!(window.try_recv().is_err());
    }

    /// A yes given after the limit was thrown away, and the question asked again; work that hangs still ends.
    #[test]
    fn the_time_a_question_waits_doesnt_count() {
        use std::time::Duration;
        let window = questions().waiting.lock().unwrap();
        let limit = Duration::from_millis(100);
        let work = move |waits| async move {
            let yes = ask("Revoke?", "Words");
            tokio::time::sleep(waits).await; // Apple asked
            yes
        };
        let asked = move |waits| {
            let rt = tokio::runtime::Runtime::new().unwrap();
            std::thread::spawn(move || rt.block_on(limited(limit, work(waits))))
        };
        for (waits, outcome) in [(limit / 4, Some(true)), (limit * 20, None)] {
            let working = asked(waits);
            let question = window.recv().unwrap();
            std::thread::sleep(limit * 2);
            question.respond(true);
            assert_eq!(working.join().unwrap(), outcome);
        }
    }

    /// A plain question's yes is 0; a list's is the row picked, and with none picked it counts as Cancel.
    #[test]
    fn a_list_answers_only_the_row_picked() {
        let rows = vec![("a".into(), "1".into()), ("b".into(), "2".into())];
        let answer = |choices: Vec<(String, String)>, chosen, accepted| {
            let (mut request, answered) = ConfirmationRequest::with_choices("t", "m", choices);
            request.chosen = chosen;
            request.respond(accepted);
            answered.recv().unwrap()
        };
        assert_eq!(answer(vec![], None, true), Some(0));
        assert_eq!(answer(vec![], None, false), None);
        assert_eq!(answer(rows.clone(), Some(1), true), Some(1));
        assert_eq!(answer(rows.clone(), None, true), None);
        assert_eq!(answer(rows, Some(1), false), None);
    }

    /// Each language's rows name the maker (a word for none) and give a whole date: made, or without the certificate's
    /// content, when it runs out.
    #[test]
    fn every_language_says_who_made_each_certificate_and_when() {
        let file = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../crates/sidelight_core/tests/fixtures/apple/qh-listAllDevelopmentCerts.plist"
        );
        let mut certs = plist::from_file::<_, CertsResponse>(file)
            .unwrap()
            .certificates;
        certs.truncate(2);
        certs[0].machine_name = Some("iloader".into());
        certs[1].machine_name = None;
        certs[1].cert_content = None;
        let made = certs[0].made_on().unwrap();
        let ends: std::time::SystemTime = certs[1].expiration_date.into();
        for lang in rust_i18n::available_locales!() {
            let date = |at| crate::screen::remote::date_with_year(at, &lang);
            let rows = super::rows(&certs, &lang);
            assert_eq!(rows[0].0, "iloader");
            assert!(rows[0].1.contains(&date(made.into())), "{lang}: {rows:?}");
            assert!(!rows[1].0.is_empty(), "{lang}: {rows:?}");
            assert!(rows[1].1.contains(&date(ends.into())), "{lang}: {rows:?}");
            assert!(rows.iter().all(|r| !r.1.contains("%{")), "{lang}: {rows:?}");
        }
        assert_eq!(super::rows(&certs, "en")[1].0, "No name");
    }

    /// An automatic update has nobody to ask: every question is no at once, nothing reaches the window, and the
    /// update learns that one was met.
    #[test]
    fn unattended_questions_are_no_at_once() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let start = std::time::Instant::now();
        let ((yes, picked), met) = rt.block_on(unattended(async {
            let rows = vec![("Mac".to_string(), "Made today".to_string())];
            (ask("Revoke?", "Words"), choose("Pick", "Words", rows))
        }));
        assert!(!yes && picked.is_none() && met);
        assert!(start.elapsed() < std::time::Duration::from_millis(100));
        let ((), met) = rt.block_on(unattended(async {}));
        assert!(!met);
        assert!(questions().waiting.lock().unwrap().try_recv().is_err());
    }
}
