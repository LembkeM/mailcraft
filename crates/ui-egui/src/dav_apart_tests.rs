// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Calendars and contacts on one server with a password each (#2607): the job, the refusal, the
//! dialogs and the credential store's names.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use mailcraft_engine::Session;
use mailcraft_model::{DavDownload, DavProblem, Id};
use serde_json::json;

use crate::dav_job::{DavDone, DavJob};
use crate::dav_password_ask::DavPasswordAsk;
use crate::dav_settings::DavSettings;
use crate::{MailApp, Services};

const NOW: i64 = 1_791_993_600;
const ONE: &str = "https://dav.example.org";
const CONTACTS: &str = "https://dav.example.org contacts";

/// Each job's kind and the passwords it was given.
type Jobs = Arc<Mutex<Vec<(bool, HashMap<String, String>)>>>;

fn app(apart: bool) -> (MailApp, Id) {
    let session = Session::at(mailcraft_engine::sample::mailbox(NOW, 0), NOW, 0);
    let mut a = MailApp::new(session, Services::default());
    a.autosave = false;
    a.session.dav_enabled = true;
    let id = a.execute("account.add", json!({"email": "ada@example.org", "incoming": {"host": "imap.example.org"}})).unwrap()["id"].as_u64().unwrap();
    a.execute(
        "account.davSet",
        json!({"id": id, "calendarHomes": [format!("{ONE}/calendars/ada/")], "contactHomes": [format!("{ONE}/addressbooks/ada/")],
               "separatePassword": true, "contactsPassword": apart}),
    )
    .unwrap();
    (a, id)
}

/// A server that takes the passwords in `taken` and refuses any other.
fn server(a: &mut MailApp, taken: &'static [&'static str]) -> Jobs {
    let jobs = Jobs::default();
    let seen = jobs.clone();
    a.services.dav = Some(Box::new(move |job: DavJob| {
        seen.lock().unwrap().push((job.ask.contacts, job.passwords.clone()));
        let (send, receive) = std::sync::mpsc::channel();
        let good = job.passwords.values().all(|p| taken.contains(&p.as_str()));
        let origins: Vec<String> = job.passwords.keys().cloned().collect();
        let download = DavDownload {
            account: job.ask.account,
            email: job.ask.email.clone(),
            server: job.ask.server.clone(),
            generation: job.ask.generation,
            contacts: job.ask.contacts,
            problem: if good { DavProblem::None } else { DavProblem::WrongPassword },
            signed_in: if good { origins.clone() } else { Vec::new() },
            refused: if good { Vec::new() } else { origins },
            ..Default::default()
        };
        send.send(DavDone { download }).unwrap();
        receive
    }));
    jobs
}

fn run(a: &mut MailApp) {
    for _ in 0..6 {
        a.dav.next = 0.0;
        a.dav_tick();
    }
}

fn sent(jobs: &Jobs, contacts: bool) -> Vec<String> {
    jobs.lock().unwrap().iter().filter(|(kind, _)| *kind == contacts).filter_map(|(_, p)| p.get(ONE).cloned()).collect()
}

#[test]
fn each_job_is_given_the_password_of_its_kind() {
    let (mut a, id) = app(true);
    let jobs = server(&mut a, &["cal", "card"]);
    assert!(a.hold_dav_password(id, ONE, "cal"));
    assert!(a.hold_dav_password(id, CONTACTS, "card"));
    run(&mut a);
    assert!(!sent(&jobs, false).is_empty() && sent(&jobs, false).iter().all(|p| p == "cal"));
    assert!(!sent(&jobs, true).is_empty() && sent(&jobs, true).iter().all(|p| p == "card"));
}

#[test]
fn a_refused_contacts_password_leaves_the_calendars_one_in_place() {
    let (mut a, id) = app(true);
    let jobs = server(&mut a, &["cal"]);
    assert!(a.hold_dav_password(id, ONE, "cal"));
    assert!(a.hold_dav_password(id, CONTACTS, "wrong"));
    run(&mut a);
    assert_eq!(a.dav_password(id, ONE).as_deref(), Some("cal"));
    assert_eq!(a.dav_password(id, CONTACTS), None);
    assert_eq!(sent(&jobs, true), vec!["wrong".to_string()], "sent once, not again");
    assert!(sent(&jobs, false).iter().all(|p| p == "cal"));
    assert_eq!(a.dav_origins_wanting_password(id), vec![CONTACTS.to_string()]);
}

#[test]
fn the_dialog_asks_for_each_and_one_is_never_given_for_the_other() {
    let (mut a, id) = app(true);
    assert_eq!(a.dav_origins_wanting_password(id), vec![ONE.to_string(), CONTACTS.to_string()]);
    let mut ask = DavPasswordAsk::open(&a, id).unwrap();
    ask.fields[0].1 = "cal".into();
    assert!(ask.give(&mut a));
    assert_eq!(a.dav_password(id, CONTACTS), None);
    assert_eq!(a.dav_origins_wanting_password(id), vec![CONTACTS.to_string()]);
    // Without the setting there is one password for the server.
    let (a, id) = app(false);
    assert_eq!(a.dav_origins_wanting_password(id), vec![ONE.to_string()]);
}

#[test]
fn saving_the_window_holds_both_and_turning_it_off_drops_the_contacts_one() {
    let (mut a, id) = app(false);
    let mut d = DavSettings::open(&a, id).unwrap();
    d.apart = true;
    *d.password.text_mut() = "cal".into();
    *d.contacts_password.text_mut() = "card".into();
    d.contacts_typed_for = d.password_origin();
    assert!(d.save(&mut a), "{}", d.error);
    assert_eq!(a.dav_password(id, ONE).as_deref(), Some("cal"));
    assert_eq!(a.dav_password(id, CONTACTS).as_deref(), Some("card"));
    let account = a.session.mailbox.account(id).unwrap();
    let calendars = MailApp::dav_secret_key(account, ONE).unwrap();
    assert_eq!(MailApp::dav_secret_key(account, CONTACTS), Some(format!("{calendars}|for=contacts")));
    let mut d = DavSettings::open(&a, id).unwrap();
    assert!(d.apart);
    d.apart = false;
    assert!(d.save(&mut a), "{}", d.error);
    assert!(!a.dav_passwords.contains_key(&(id, CONTACTS.to_string())));
    assert_eq!(a.dav_password(id, ONE).as_deref(), Some("cal"));
}

#[test]
fn a_contacts_password_of_its_own_never_means_the_mail_password() {
    let (mut a, id) = app(false);
    a.passwords.insert(id, "mail".into());
    a.execute("account.davSet", json!({"id": id, "separatePassword": false})).unwrap();
    a.execute("account.davSet", json!({"id": id, "contactsPassword": true})).unwrap();
    assert!(a.session.mailbox.account(id).unwrap().dav_own_password());
    assert_eq!(a.dav_password(id, ONE), None);
    assert_eq!(a.dav_password(id, CONTACTS), None);
    a.execute("account.davSet", json!({"id": id, "separatePassword": false})).unwrap();
    assert!(!a.session.mailbox.account(id).unwrap().dav.as_ref().unwrap().contacts_password);
}
