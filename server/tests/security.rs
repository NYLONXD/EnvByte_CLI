//! What the API must refuse: ways around a removal, a rotation, a password or
//! the limits.

mod harness;

use axum::http::StatusCode;
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use harness::{mailed, Harness, PASSWORD};
use serde_json::{json, Value};
use sqlx::PgPool;

const CONTENT: &str = "greenbyte:v3:opaque";

// ---------------------------------------------------------------- identity keys

#[sqlx::test]
async fn replacing_an_identity_key_takes_the_password_and_is_seen(pool: PgPool) {
    let api = Harness::new(pool).await;
    let alice = api.account("alice").await;
    let bob = api.account("bob").await;
    let project_id = api.create_project(&alice, "payments").await;
    let invitation = api.invite(&alice, &bob, &project_id).await;
    assert_eq!(api.join(&bob, &invitation).await, StatusCode::OK);

    let publish = |body: Value| api.call("PUT", "/users/me/key", Some(&bob.token), body);
    let other_key = BASE64.encode([42_u8; 32]);

    // The session alone is not enough, and neither is a guess.
    let (status, refused) = publish(json!({ "public_key": other_key })).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        refused["error"]
            .as_str()
            .unwrap()
            .contains("identity replace"),
        "the refusal must say what to do: {refused}"
    );
    let (status, _) =
        publish(json!({ "public_key": other_key, "password": "not-the-password" })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (_, me) = api
        .call("GET", "/users/me", Some(&bob.token), Value::Null)
        .await;
    assert_eq!(me["public_key"], bob.public_key.as_str());

    // Publishing the key that is already there stays harmless.
    let (status, unchanged) = publish(json!({ "public_key": bob.public_key })).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(unchanged["changed"], false);

    let (status, replaced) =
        publish(json!({ "public_key": other_key, "password": PASSWORD })).await;
    assert_eq!(status, StatusCode::OK, "{replaced}");

    // Bob hears about it, and so does the admin of every project he is in.
    let fingerprint = mailed(&api.email.replaced_keys, &bob.email).await;
    let audit = api.audit(&alice, &project_id).await;
    let (actor, _, metadata) = audit
        .iter()
        .find(|(_, action, _)| action == "identity.key_replaced")
        .expect("the replacement is in the project's audit log");
    assert_eq!(actor, "bob");
    assert_eq!(metadata["new_fingerprint"], fingerprint.as_str());
    assert_ne!(metadata["old_fingerprint"], metadata["new_fingerprint"]);
}

// ---------------------------------------------------------------- sessions

#[sqlx::test]
async fn a_password_reset_ends_every_session(pool: PgPool) {
    let api = Harness::new(pool).await;
    let alice = api.account("alice").await;
    let me = |token: String| {
        let api = &api;
        async move {
            api.call("GET", "/users/me", Some(&token), Value::Null)
                .await
                .0
        }
    };
    assert_eq!(me(alice.token.clone()).await, StatusCode::OK);

    let token = api.reset_token(&alice.email).await;
    let changed = "an-entirely-new-password";
    assert_eq!(
        api.reset_password(&alice.email, "0".repeat(64).as_str(), changed)
            .await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        api.reset_password(&alice.email, &token, changed).await,
        StatusCode::OK
    );

    assert_eq!(me(alice.token.clone()).await, StatusCode::UNAUTHORIZED);
    let (status, _) = api
        .call(
            "POST",
            "/auth/refresh",
            None,
            json!({ "refresh_token": alice.refresh_token }),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, session) = api.login(&alice.email, changed).await;
    assert_eq!(status, StatusCode::OK);
    let token = session["token"].as_str().unwrap().to_string();
    assert_eq!(me(token).await, StatusCode::OK);
}

/// Whoever holds the old password may be signing in at the very moment it is
/// changed. Whichever comes first, nothing they get may outlast the change.
#[sqlx::test]
async fn no_session_slips_past_a_password_reset(pool: PgPool) {
    let api = Harness::new(pool).await;
    let alice = api.account("alice").await;
    let mut password = PASSWORD.to_string();
    // As many as one address may request in an hour.
    for round in 0..5 {
        let token = api.reset_token(&alice.email).await;
        let (_, session) = api.login(&alice.email, &password).await;
        let refresh = json!({ "refresh_token": session["refresh_token"] });
        let changed = format!("changed-password-{round}");

        let (reset, (_, signed_in), (_, refreshed)) = tokio::join!(
            api.reset_password(&alice.email, &token, &changed),
            api.login(&alice.email, &password),
            api.call("POST", "/auth/refresh", None, refresh),
        );
        assert_eq!(reset, StatusCode::OK);
        for session in [signed_in, refreshed] {
            let Some(token) = session["refresh_token"].as_str() else {
                continue;
            };
            let (status, _) = api
                .call(
                    "POST",
                    "/auth/refresh",
                    None,
                    json!({ "refresh_token": token }),
                )
                .await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "round {round}");
        }
        password = changed;
    }
}

#[sqlx::test]
async fn a_refresh_token_works_once(pool: PgPool) {
    let api = Harness::new(pool).await;
    let alice = api.account("alice").await;
    let refresh = || {
        api.call(
            "POST",
            "/auth/refresh",
            None,
            json!({ "refresh_token": alice.refresh_token }),
        )
    };
    let ((first, _), (second, _)) = tokio::join!(refresh(), refresh());
    let mut statuses = [first, second];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::OK, StatusCode::UNAUTHORIZED]);
}

// ---------------------------------------------------------------- invitations

#[sqlx::test]
async fn a_removed_member_cannot_return_with_an_old_invitation(pool: PgPool) {
    let api = Harness::new(pool).await;
    let alice = api.account("alice").await;
    let bob = api.account("bob").await;
    let project_id = api.create_project(&alice, "payments").await;

    // Only the newest invitation counts.
    let first = api.invite(&alice, &bob, &project_id).await;
    let second = api.invite(&alice, &bob, &project_id).await;
    assert_eq!(api.join(&bob, &first).await, StatusCode::UNAUTHORIZED);
    assert_eq!(api.join(&bob, &second).await, StatusCode::OK);

    let (status, _) = api.remove(&alice, &bob.user_id, &project_id).await;
    assert_eq!(status, StatusCode::OK);
    for old in [&first, &second] {
        assert_eq!(api.join(&bob, old).await, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(
        api.pull(&bob, &project_id).await.0,
        StatusCode::FORBIDDEN,
        "Bob is out"
    );
}

#[sqlx::test]
async fn an_open_invitation_can_be_seen_and_taken_back(pool: PgPool) {
    let api = Harness::new(pool.clone()).await;
    let alice = api.account("alice").await;
    let bob = api.account("bob").await;
    let carol = api.account("carol").await;
    let project_id = api.create_project(&alice, "payments").await;
    let carols = api.invite(&alice, &carol, &project_id).await;
    assert_eq!(api.join(&carol, &carols).await, StatusCode::OK);
    let invitation = api.invite(&alice, &bob, &project_id).await;

    let list = |token: String| {
        let (api, project_id) = (&api, &project_id);
        async move {
            let uri = format!("/projects/{project_id}/invitations");
            api.call("GET", &uri, Some(&token), Value::Null).await
        }
    };
    let (status, open) = list(alice.token.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(open.as_array().unwrap().len(), 1, "{open}");
    assert_eq!(open[0]["email"], bob.email.as_str());
    assert_eq!(open[0]["user_id"], bob.user_id.as_str());
    assert_eq!(open[0]["invited_by"], "alice");
    let (status, _) = list(carol.token.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "for admins only");

    let (status, taken_back) = api.remove(&alice, &bob.user_id, &project_id).await;
    assert_eq!(status, StatusCode::OK, "{taken_back}");
    assert_eq!(taken_back["invitation_revoked"], true);
    assert_eq!(taken_back["rotation_required"], false);
    assert_eq!(api.join(&bob, &invitation).await, StatusCode::UNAUTHORIZED);
    let (_, open) = list(alice.token.clone()).await;
    assert_eq!(open, json!([]));
    let sealed = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM project_key_grants g JOIN users u ON u.id = g.user_id
         WHERE u.username = 'bob'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(sealed, 0, "the key sealed for him is gone too");

    let (status, _) = api.remove(&alice, &bob.user_id, &project_id).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Changing your mind works.
    let invitation = api.invite(&alice, &bob, &project_id).await;
    assert_eq!(api.join(&bob, &invitation).await, StatusCode::OK);
}

#[sqlx::test]
async fn removing_an_admin_closes_the_invitations_they_sent(pool: PgPool) {
    let api = Harness::new(pool).await;
    let alice = api.account("alice").await;
    let bob = api.account("bob").await;
    let carol = api.account("carol").await;
    let dave = api.account("dave").await;
    let project_id = api.create_project(&alice, "payments").await;
    let invitation = api.invite(&alice, &bob, &project_id).await;
    assert_eq!(api.join(&bob, &invitation).await, StatusCode::OK);
    let (status, _) = api
        .call(
            "PATCH",
            &format!("/projects/{project_id}/collaborators/{}", bob.user_id),
            Some(&alice.token),
            json!({ "role": "admin" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let from_bob = api.invite(&bob, &carol, &project_id).await;
    let from_alice = api.invite(&alice, &dave, &project_id).await;
    let (status, removed) = api.remove(&alice, &bob.user_id, &project_id).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(removed["invitations_revoked"], json!([carol.email]));

    assert_eq!(api.join(&carol, &from_bob).await, StatusCode::UNAUTHORIZED);
    assert_eq!(api.join(&dave, &from_alice).await, StatusCode::OK);
}

/// Joining and being taken off the list can happen at the same moment. Both
/// orders are fine as long as nobody is left inside.
#[sqlx::test]
async fn joining_while_being_removed_leaves_nobody_inside(pool: PgPool) {
    let api = Harness::new(pool).await;
    let alice = api.account("alice").await;
    let bob = api.account("bob").await;
    let project_id = api.create_project(&alice, "payments").await;
    for round in 0..12 {
        let invitation = api.invite(&alice, &bob, &project_id).await;
        let (_, (removed, _)) = tokio::join!(
            api.join(&bob, &invitation),
            api.remove(&alice, &bob.user_id, &project_id),
        );
        assert_eq!(removed, StatusCode::OK, "round {round}");
        assert_eq!(
            api.pull(&bob, &project_id).await.0,
            StatusCode::FORBIDDEN,
            "round {round}"
        );
    }
}

#[sqlx::test]
async fn a_rotation_closes_open_invitations(pool: PgPool) {
    let api = Harness::new(pool).await;
    let alice = api.account("alice").await;
    let bob = api.account("bob").await;
    let project_id = api.create_project(&alice, "payments").await;
    let invitation = api.invite(&alice, &bob, &project_id).await;

    let (status, rotated) = api.rotate(&alice, &[&alice], &project_id, 2).await;
    assert_eq!(status, StatusCode::OK, "{rotated}");
    assert_eq!(rotated["invitations_revoked"], json!([bob.email]));
    assert_eq!(api.join(&bob, &invitation).await, StatusCode::UNAUTHORIZED);

    // A key sealed before the rotation is not passed off as the current one.
    let (status, stale) = api
        .call(
            "POST",
            &format!("/projects/{project_id}/collaborators"),
            Some(&alice.token),
            json!({ "email": bob.email, "wrapped_key": "sealed", "key_version": 1 }),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{stale}");
    let (status, _) = api
        .call(
            "POST",
            &format!("/projects/{project_id}/collaborators"),
            Some(&alice.token),
            json!({ "email": bob.email, "wrapped_key": "sealed", "key_version": 2 }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
}

// ---------------------------------------------------------------- files

#[sqlx::test]
async fn a_rollback_never_returns_to_a_retired_key(pool: PgPool) {
    let api = Harness::new(pool).await;
    let alice = api.account("alice").await;
    let project_id = api.create_project(&alice, "payments").await;
    let (_, first) = api.push(&alice, &project_id, ".env", "first", 1).await;
    let (_, second) = api.push(&alice, &project_id, ".env", "second", 1).await;
    let rollback = |commit: Value| {
        let (api, alice, project_id) = (&api, &alice, &project_id);
        async move {
            api.call(
                "POST",
                &format!("/projects/{project_id}/rollback"),
                Some(&alice.token),
                json!({ "commit_id": commit }),
            )
            .await
        }
    };

    let (status, _) = rollback(first["commit_id"].clone()).await;
    assert_eq!(status, StatusCode::OK, "same key, nothing to object to");

    let (status, _) = api.rotate(&alice, &[&alice], &project_id, 2).await;
    assert_eq!(status, StatusCode::OK);
    for commit in [&first, &second] {
        let (status, refused) = rollback(commit["commit_id"].clone()).await;
        assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    }
    let (_, files) = api.pull(&alice, &project_id).await;
    assert_eq!(files[0]["key_version"], 2);
}

#[sqlx::test]
async fn downloads_show_in_the_audit_log_once_an_hour(pool: PgPool) {
    let api = Harness::new(pool.clone()).await;
    let alice = api.account("alice").await;
    let bob = api.account("bob").await;
    let project_id = api.create_project(&alice, "payments").await;
    let invitation = api.invite(&alice, &bob, &project_id).await;
    assert_eq!(api.join(&bob, &invitation).await, StatusCode::OK);

    let pulls = || async {
        let mut actors: Vec<String> = api
            .audit(&alice, &project_id)
            .await
            .into_iter()
            .filter(|(_, action, _)| action == "env.pulled")
            .map(|(actor, ..)| actor)
            .collect();
        actors.sort();
        actors
    };
    for _ in 0..3 {
        api.pull(&bob, &project_id).await;
    }
    assert_eq!(pulls().await, ["bob"]);
    api.pull(&alice, &project_id).await;
    assert_eq!(pulls().await, ["alice", "bob"]);

    sqlx::query("UPDATE audit_events SET created_at = created_at - interval '2 hours'")
        .execute(&pool)
        .await
        .unwrap();
    api.pull(&bob, &project_id).await;
    assert_eq!(pulls().await, ["alice", "bob", "bob"]);
}

#[sqlx::test]
async fn new_files_need_a_plain_name(pool: PgPool) {
    let api = Harness::new(pool.clone()).await;
    let alice = api.account("alice").await;
    let project_id = api.create_project(&alice, "payments").await;
    for name in [".envbyte", ".envrc", ".env.\u{1b}[2K", ".env/../x"] {
        let (status, _) = api.push(&alice, &project_id, name, CONTENT, 1).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "accepted {name:?}");
    }
    let (_, files) = api.pull(&alice, &project_id).await;
    assert_eq!(files, json!([]), "a refused push must leave nothing behind");

    // One stored before the rule keeps working, rotation included.
    let (status, _) = api.push(&alice, &project_id, ".env.old", CONTENT, 1).await;
    assert_eq!(status, StatusCode::OK);
    sqlx::query("UPDATE env_files SET filename = '.envrc'")
        .execute(&pool)
        .await
        .unwrap();
    let (status, _) = api.push(&alice, &project_id, ".envrc", CONTENT, 1).await;
    assert_eq!(status, StatusCode::OK);
    let (status, rotated) = api.rotate(&alice, &[&alice], &project_id, 2).await;
    assert_eq!(status, StatusCode::OK, "{rotated}");
}

// ---------------------------------------------------------------- limits

#[sqlx::test]
async fn the_size_limit_is_the_documented_one(pool: PgPool) {
    let api = Harness::new(pool).await;
    let alice = api.account("alice").await;
    let project_id = api.create_project(&alice, "payments").await;
    let largest = "a".repeat(2 * 1024 * 1024);
    for name in [".env.a", ".env.b"] {
        let (status, body) = api.push(&alice, &project_id, name, &largest, 1).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let (status, _) = api
        .push(&alice, &project_id, ".env", &format!("{largest}a"), 1)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // A rotation sends all of them together, well past what one push may.
    let (status, rotated) = api.rotate(&alice, &[&alice], &project_id, 2).await;
    assert_eq!(status, StatusCode::OK, "{rotated}");
}

#[sqlx::test]
async fn one_owner_can_only_fill_their_share(pool: PgPool) {
    let api = Harness::configured(pool, |config| {
        config.max_storage_bytes_per_owner = 100 * 1024;
    })
    .await;
    let alice = api.account("alice").await;
    let bob = api.account("bob").await;
    let first = api.create_project(&alice, "first").await;
    let second = api.create_project(&alice, "second").await;
    let content = "a".repeat(39 * 1024);

    let (status, _) = api.push(&alice, &first, ".env", &content, 1).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = api.push(&alice, &second, ".env", &content, 1).await;
    assert_eq!(status, StatusCode::OK);
    let (status, full) = api.push(&alice, &second, ".env", &content, 1).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        full["error"].as_str().unwrap().contains("no room"),
        "{full}"
    );

    // Being full must not stand in the way of shutting someone out.
    let (status, rotated) = api.rotate(&alice, &[&alice], &first, 2).await;
    assert_eq!(status, StatusCode::OK, "{rotated}");

    // Nor does it touch anyone else.
    let bobs = api.create_project(&bob, "bobs").await;
    let (status, _) = api.push(&bob, &bobs, ".env", &content, 1).await;
    assert_eq!(status, StatusCode::OK);
}

#[sqlx::test]
async fn simultaneous_pushes_cannot_share_the_last_of_the_space(pool: PgPool) {
    let api = Harness::configured(pool.clone(), |config| {
        config.max_storage_bytes_per_owner = 100 * 1024;
    })
    .await;
    let alice = api.account("alice").await;
    let first = api.create_project(&alice, "first").await;
    let second = api.create_project(&alice, "second").await;
    let content = "a".repeat(60 * 1024);
    // Repeated because the first round only opens the database connections,
    // which is slow enough to keep the two pushes apart.
    for round in 0..10 {
        let ((one, _), (other, _)) = tokio::join!(
            api.push(&alice, &first, ".env", &content, 1),
            api.push(&alice, &second, ".env", &content, 1),
        );
        let mut statuses = [one, other];
        statuses.sort();
        assert_eq!(
            statuses,
            [StatusCode::OK, StatusCode::CONFLICT],
            "round {round}"
        );
        sqlx::query("DELETE FROM env_files")
            .execute(&pool)
            .await
            .unwrap();
    }
}

#[sqlx::test]
async fn one_account_can_only_own_so_many_projects(pool: PgPool) {
    let api = Harness::configured(pool, |config| config.max_projects_per_owner = 2).await;
    let alice = api.account("alice").await;
    api.create_project(&alice, "one").await;
    api.create_project(&alice, "two").await;
    let (status, _) = api
        .call(
            "POST",
            "/projects",
            Some(&alice.token),
            json!({ "name": "three", "wrapped_key": "sealed" }),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[sqlx::test]
async fn wrong_passwords_add_up_per_account(pool: PgPool) {
    let api = Harness::configured(pool, |config| config.failed_logins_per_account = 3).await;
    let alice = api.account("alice").await;
    let bob = api.account("bob").await;

    // A correct one in between starts the count again.
    for password in ["wrong", "wrong", PASSWORD, "wrong", "wrong", "wrong"] {
        let expected = if password == PASSWORD {
            StatusCode::OK
        } else {
            StatusCode::UNAUTHORIZED
        };
        assert_eq!(api.login(&alice.email, password).await.0, expected);
    }
    let (status, refused) = api.login(&alice.email, PASSWORD).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{refused}");
    // Asking to replace the identity key is no way around it.
    let (status, _) = api
        .call(
            "PUT",
            "/users/me/key",
            Some(&alice.token),
            json!({ "public_key": BASE64.encode([9_u8; 32]), "password": PASSWORD }),
        )
        .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(api.login(&bob.email, PASSWORD).await.0, StatusCode::OK);

    // An address nobody registered behaves the same, or the limit would tell.
    for _ in 0..3 {
        let (status, _) = api.login("nobody@example.com", "wrong").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let (status, _) = api.login("nobody@example.com", "wrong").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);

    // Someone else's guessing must not keep Alice out: a reset lets her in.
    let token = api.reset_token(&alice.email).await;
    let changed = "an-entirely-new-password";
    assert_eq!(
        api.reset_password(&alice.email, &token, changed).await,
        StatusCode::OK
    );
    assert_eq!(api.login(&alice.email, changed).await.0, StatusCode::OK);
}

#[sqlx::test]
async fn sign_ups_and_changes_have_an_hourly_limit(pool: PgPool) {
    let api = Harness::configured(pool, |config| {
        config.signups_per_hour = 1;
        config.writes_per_hour = 3;
    })
    .await;
    // Publishing the identity key was the first change.
    let alice = api.account("alice").await;
    let (status, _) = api
        .call(
            "POST",
            "/auth/signup",
            None,
            json!({ "username": "bob", "email": "bob@example.com", "password": PASSWORD }),
        )
        .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);

    let project_id = api.create_project(&alice, "payments").await;
    let (status, _) = api.push(&alice, &project_id, ".env", CONTENT, 1).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = api.push(&alice, &project_id, ".env", CONTENT, 1).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        api.pull(&alice, &project_id).await.0,
        StatusCode::OK,
        "reading is not limited"
    );
}

#[sqlx::test]
async fn invitation_mail_has_an_hourly_limit(pool: PgPool) {
    let api = Harness::configured(pool, |config| config.invitations_per_hour = 1).await;
    let alice = api.account("alice").await;
    let bob = api.account("bob").await;
    let project_id = api.create_project(&alice, "payments").await;
    api.invite(&alice, &bob, &project_id).await;
    let (status, _) = api
        .call(
            "POST",
            &format!("/projects/{project_id}/collaborators"),
            Some(&alice.token),
            json!({ "email": bob.email, "wrapped_key": "sealed" }),
        )
        .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
}

#[sqlx::test]
async fn a_reset_can_only_be_requested_so_often(pool: PgPool) {
    let api = Harness::new(pool.clone()).await;
    let alice = api.account("alice").await;
    for _ in 0..12 {
        let (status, _) = api
            .call(
                "POST",
                "/auth/forgot-password",
                None,
                json!({ "email": alice.email }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "the answer never changes");
    }
    // Let the ones that were accepted finish.
    let sent = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM password_resets")
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    for _ in 0..200 {
        if sent().await >= 5 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    assert_eq!(sent().await, 5);
}
