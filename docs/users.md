# Sign-in and users

By default, the [self-hosted server](server-worker.md) has one owner token, and whoever holds it controls everything. If several people use
the server, connect it to your identity provider instead. Each person then signs in with their own account and **sees only their own
devices**. That goes for admins too.

This works with any provider that supports [OpenID Connect](https://openid.net/specs/openid-connect-core-1_0.html) and can send a person's
groups. [Keycloak](#keycloak) and [Authentik](#authentik) are worked through below.

> **What has been tried:** the Keycloak client steps, against a real Keycloak. The Authentik steps and the Zitadel notes follow their documentation and
> haven't been tried.

## What each role can do

| | User | Admin |
| --- | --- | --- |
| See the apps in the library | Yes | Yes |
| Add, pair and remove devices | Their own | Their own |
| Install, update and refresh apps | On their own devices | On their own devices |
| See and use devices without an owner, and give a device to someone | No | Yes |
| Import, download or delete IPAs, choose defaults, follow apps from links | No | Yes |
| Manage Apple Accounts, certificates and signing files | No | Yes |
| Export signed apps, or share the signing key with an app | No | Yes |
| See who has signed in, sign them out, remove them | No | Yes |

- **The library and the Apple Accounts are shared.** A user's apps are signed with the account an admin set up, so
  [Apple's limits](server-worker.md#limits) on apps and devices are shared too.
- **Admins don't see other people's devices,** apps or activity, on the page or through the API. The **Users** list shows only how many devices each
  person has.
- **Users still have to trust the admins.** Admins choose what is in the library, including the releases that followed apps update to. They can also
  sign out the Apple Account or remove a person with all their devices.
- **Followed apps are shared, but each device's automatic updates are not.** Admins see only their own devices' updates. Still, when one admin chooses
  **Check now** and there is a new release, it can also start updates that other admins have already turned on for their devices, sooner than planned.
- **Whoever controls the server itself can still read everything.** Its storage and backups hold every device's pairing, name and history, and
  its settings decide who gets in. Hiding devices from admins doesn't protect them from that person.
- **You manage people at the provider.** Sidelight has no passwords of its own. It keeps the name, email address and role of everyone who has
  signed in, to show in the **Users** list.
- **Whoever controls the provider controls the server,** because they can put anyone in the admin group.

## Before you start

- **The server needs one HTTPS address** that everyone opens, such as `https://store.example.com` or its
  [Tailscale address](server-worker.md#connect-the-server-to-tailscale). Plain HTTP works only for `localhost`.
- **The server must be able to reach the provider** over HTTPS. The provider never contacts the server, so the server can stay private.
- **Keep it private if you can.** The server finishes only a few sign-ins at a time, and anyone who can reach it can try to use those up, so that others
  can't sign in for a while. If it's on the public internet, limit how often one address can call `/api/v1/auth/` in your HTTPS gateway.
- **Make two groups at the provider,** one for admins and one for users, and add people to them. This page uses `sidelight-admins` and
  `sidelight-users`. Someone in both is an admin. Someone in neither can't sign in.

## Set up the provider

Every provider needs the same things:

| Setting | Value |
| --- | --- |
| Type | OpenID Connect, authorization code flow |
| Redirect URI | `https://store.example.com/api/v1/auth/callback`, with your own address and nothing else changed |
| Client type | Confidential, with a client secret. A public client also works, because the server always uses PKCE with S256 |
| ID token signature | RSA, ECDSA or EdDSA. The server refuses unsigned tokens and ones signed with the client secret (`HS256`) |
| Groups | A `groups` claim in the ID token or the userinfo reply |

### Keycloak

1. In your realm, open **Clients → Create client**. Choose **OpenID Connect** and enter `sidelight` as the client ID.
2. Turn on **Client authentication** and leave **Standard flow** on. The other flows aren't needed.
3. Enter the redirect URI above under **Valid redirect URIs**, then save.
4. Copy the client secret from the **Credentials** tab.
5. **Add the groups, which Keycloak doesn't send by itself.** Open **Client scopes → sidelight-dedicated**, add a mapper by configuration and
   choose **Group Membership**. Set **Token Claim Name** to `groups` and keep **Add to ID token** on.

The issuer is `https://id.example.com/realms/<realm>`, with no slash at the end.

- **Full group path** can stay on. Keycloak then sends `/sidelight-users`, and the server ignores that first slash. For a group inside another one,
  write the whole path, such as `family/sidelight-users`, or turn the option off.
- **If sign-in fails and the log says `the identity provider refused a scope`,** the realm has a scope named `groups` that this client may not use.
  Keycloak shows no error of its own. It sends the browser straight back, and Sidelight says only that sign-in didn't work. Add the scope to the client,
  or set `SIDELIGHT_OIDC_SCOPES="openid profile email"`.
- **To use realm roles instead of groups,** set `SIDELIGHT_OIDC_GROUPS_CLAIM=realm_access.roles` and make the **realm roles** mapper in
  the `roles` client scope add them to the ID token. By default they are only in the access token, which the server doesn't read.

### Authentik

1. In the admin interface, open **Applications → Applications → New Application**. Give it a name and note its **slug**.
2. Choose **OAuth2/OpenID Connect** as the provider type and **Confidential** as the client type.
3. Add the redirect URI above, with **Strict** matching.
4. **Select a signing key.** Without one, Authentik signs with the client secret, which the server refuses.
5. Note the client ID and client secret.

The issuer is `https://auth.example.com/application/o/<slug>/`, **with the slash at the end**. Keep the default issuer mode, where each provider has its
own issuer.

Authentik's default `profile` scope already sends the names of a person's groups, so no mapping is needed. By default, everyone can open a new
application. The server still checks the groups, but you can also bind both groups to the application in Authentik.

### Zitadel and other providers

- **An ID token may name other clients too.** Zitadel lists every client in the project, and the project itself, as the token's audience. The server accepts
  that if Sidelight's client ID is among them and the token's `azp` claim is also Sidelight's client ID, which Zitadel sends.
- **The groups must be a list of names, or one name.** [Zitadel's own roles claim](https://zitadel.com/docs/guides/integrate/retrieve-user-roles) is
  neither, so the server finds no groups in it. Add a Zitadel action that sends the role names as a list in a `groups` claim.

## Set up the server

| Setting | Meaning |
| --- | --- |
| `SIDELIGHT_OIDC_ISSUER` | The issuer, exactly as the provider writes it. **Setting it turns this sign-in on** |
| `SIDELIGHT_OIDC_CLIENT_ID` | Required |
| `SIDELIGHT_PUBLIC_URL` | Required. The address people open, without a path |
| `SIDELIGHT_OIDC_CLIENT_SECRET_FILE` | A file that holds the client secret. Leave it out for a public client |
| `SIDELIGHT_OIDC_ADMIN_GROUPS` | Groups whose members are admins, separated by commas. Default `admin` |
| `SIDELIGHT_OIDC_USER_GROUPS` | Groups whose members are users. Default `user` |
| `SIDELIGHT_OIDC_GROUPS_CLAIM` | The claim that holds the groups. Default `groups`. Write a nested one with dots |
| `SIDELIGHT_OIDC_SCOPES` | Default `openid profile email`, plus `groups` if the provider offers it |
| `SIDELIGHT_OIDC_SESSION_HOURS` | How long a sign-in lasts, from 1 to 168 hours. Default 12 |
| `SIDELIGHT_OIDC_CA_FILE` | A PEM file, for a provider whose certificate comes from your own authority. It adds to the public ones, and is read again for each sign-in |

Group names must match exactly, including capitals. **If a required setting is missing or wrong, the server doesn't start** and its log says which
one. It never goes back to the owner token by itself.

### Docker Compose

Save the client secret in a file outside the repository that [the container's user can read](server-store.md#s3-compatible-storage), such as
one owned by UID 65532 with mode 0400. Then add `compose.oidc.yaml` to the files you already use:

```sh
export COMPOSE_FILE=compose.yaml:compose.tailscale.yaml:compose.oidc.yaml
export SIDELIGHT_PUBLIC_URL=https://sidelight.example.ts.net
export SIDELIGHT_OIDC_ISSUER=https://id.example.com/realms/home
export SIDELIGHT_OIDC_CLIENT_ID=sidelight
export SIDELIGHT_OIDC_CLIENT_SECRET_FILE=/etc/sidelight/oidc-client-secret
export SIDELIGHT_OIDC_ADMIN_GROUPS=sidelight-admins
export SIDELIGHT_OIDC_USER_GROUPS=sidelight-users
docker compose up -d --no-build --wait
```

Leave out `compose.tailscale.yaml` if you use your own HTTPS gateway, and add `compose.s3.yaml` if you use S3. **Set all of these in every new terminal**
before a `docker compose` command. Without `compose.oidc.yaml`, `up` starts the server with the owner token again.

After you replace the client secret or CA file, run `docker compose restart api`.

### Kubernetes

With the [Helm chart](../charts/sidelight/README.md#let-people-sign-in), set `auth.oidc`. With Kustomize, edit the
[oidc component](../deploy/kubernetes/oidc/kustomization.yaml) and add it to your overlay. The chart can also
[take a private CA](../charts/sidelight/README.md#trust-a-private-ca) from a ConfigMap, a Secret or trust-manager. Both read the client secret from a Secret:

```sh
kubectl create secret generic sidelight-oidc --from-file=client-secret=/etc/sidelight/oidc-client-secret
```

## Sign in

Open the server's address and choose **Sign in**. If that fails, the page says why in general terms, and the server's log has a line starting
`Sign-in failed:` with the exact reason.

| The page or log says | Check |
| --- | --- |
| Your account isn't in a group that can use this server, or `none of the groups` | The person's groups, the names in the settings, and that the provider sends the claim |
| `no pending sign-in`, again and again | `SIDELIGHT_PUBLIC_URL` is the address in the browser, and cookies are allowed |
| `the identity provider refused the client ID or secret` | The client ID and the secret file. Restart the server after changing the file |
| `the identity provider refused a scope` | `SIDELIGHT_OIDC_SCOPES`, and which scopes the provider lets this client ask for. See [Keycloak](#keycloak) |
| `the identity provider refused the request` | The client's settings at the provider, such as the authorization code flow. The provider's own log says more |
| `the ID token is for another client`, or `has no azp claim that names this client` | The client ID. See [other providers](#zitadel-and-other-providers) |
| `too many sign-ins at once` | Try again. If it keeps happening, [limit the requests](#before-you-start) |
| `could not read the identity provider's discovery or keys` | The server can reach the issuer, and the issuer matches exactly, including any slash at the end |
| `signature could not be verified` | The provider signs with RSA, ECDSA or EdDSA, not with the client secret |
| The provider complains about the redirect URI | It is registered exactly as in the table above |

**If the wrong account is signed in at the provider,** and it isn't in a group, choose **Use a different account** on that page. The provider then asks you to
sign in again. Keycloak shows the same account with only a password field. To enter another name, choose the **Restart login** icon next to the account's name.

**One browser has one sign-in for all its tabs.** If someone else signs in from another tab, the open pages start again as that person, and nothing you
do on an old page counts as theirs. The page may say that some imports or changes haven't finished.

## Add your own device

Users can do this themselves. An admin first has to [allow setup from the web page](server-worker.md#1-start-the-server) and
[device changes](server-worker.md#4-allow-device-changes), and sign in to an Apple Account. **While web setup is on, every user can pair devices
of their own.**

1. Choose **Add device**, pick the kind and give it a name. It belongs to you from then on.
2. Follow [the steps for the device](server-worker.md#2-set-up-a-device).
3. **When the desktop app asks for the owner token, use a desktop token.** Choose **Get a desktop token** on the page and paste it there. The page shows
   it only once.

A desktop token lasts one hour, or until you sign out. Getting a new one ends the old one. It can only list and set up devices, so it can't
install apps. Admins need one too, because a device added or paired with the owner token stays without an owner.

The server also has to be able to reach the device. Depending on [how it connects](server-worker.md#connect-the-server-to-tailscale), an admin may have to
allow the device's address in Tailscale or in the deployment first.

## Linked computers

The Sidelight app can sign in to the server too, and then use it as you. This works the same with [only an owner token](server-worker.md#1-start-the-server), except that the app asks for
that token instead of opening the browser. It doesn't save it.

Linking starts in the app, which opens the server's page. Check the name of the computer, then choose **Approve**. **Only approve what you have just started yourself.**

| | For everyday work | Unlocked |
| --- | --- | --- |
| Lasts | 30 days, then link again | An hour at most, or until you sign out in that browser, or the server restarts |
| Can | See the library, your devices and their apps. Install, update and refresh. Admins can add apps to the library | Everything your role allows, such as devices, and for admins Apple Accounts, signing files, users and sources |

The app asks for a new approval whenever it needs more. No linked computer can approve another one.

**To see or end them,** open your account and choose **Linked computers**. With the owner token, the button is at the bottom of the library. **Remove** ends the computer's access at once. Apps on
your devices stay and keep refreshing.

- **If a computer is lost or sold, remove it here.** Until then, whoever can use the app on it can install apps from the library on your devices, or stop managing them.
- **Signing out in the browser doesn't end a link.** **Sign out everywhere** does. So does changing the client ID, the groups claim or the group names, turning this sign-in on or off, or, without it, changing the owner token.
- A link has the lower of the role you had when you approved it and the one from your latest sign-in.
- You can link 10 computers.

## Claim existing devices

Devices added before you turned this on, or added with the owner token, have no owner. **Every admin sees them,** marked **No owner**, and users don't.
Give each one an owner:

- **Yours:** as an admin, choose the device, then **Make this mine**.
- **Someone else's:** ask the person to sign in once, so that the server knows them. Then choose the device, **Give to someone**, and pick them.
  **It disappears from your page, and you can't take it back.** Only they can see it from then on.

The pairing and apps stay, and the apps keep refreshing. If the person already has a device with the same name, the server adds a number to this one. If the server
is busy, try again when its work is finished. You can also give away a device of your own this way.

**Giving a device to someone else ends its automatic updates from followed sources,** including any that are waiting. An admin chose those, and a user couldn't turn
them off. If the new owner is an admin, they can turn them on again. Making a device yours keeps them, so check them under **Sources**.

## When someone leaves

**Changes at the provider count from the next sign-in.** Someone who is already signed in keeps their access and role until that sign-in ends, up to
12 hours by default. **A [linked computer](#linked-computers) keeps its access for up to 30 days,** so don't skip step 2. **Their devices keep refreshing even after that,** because automatic refreshes and updates don't need anyone to be signed in.

**An admin who becomes a user keeps the automatic updates they had turned on.** They can no longer open **Sources** to turn them off, but **Stop managing** on the app
ends both its updates and its refreshes.

1. **At the provider,** disable the person or take them out of the groups. Otherwise they can sign straight back in.
2. **In Sidelight,** open your account, then **Users**, and choose one:
   - **Sign out everywhere** ends their access on the server at once, including their desktop token and linked computers. An upload or change that the server hasn't saved by
     then is refused, but a job it has already started finishes. A page they left open can keep showing what it already had for up to about a minute, but
     can't load or change anything. Their devices stay and keep refreshing.
   - **Remove** also removes all their devices. The server deletes the pairings, history and signed files, and stops refreshing the apps. This can't
     be undone. If the server is busy, they are signed out but not yet removed, so choose **Remove** again a little later.

The server tells you how many devices this removes, but not which. The apps stay on the devices and stop opening when their signature expires. An admin can't
remove themselves.

**To keep a device,** its owner should remove it and let the new owner add it again, or an admin who still has access can give away their own. Do this before
you remove the person.

Signing out of Sidelight doesn't sign you out at the provider. On a shared computer, sign out there too.

## The owner token

It no longer works in the browser. As `Authorization: Bearer <token>` it still has admin rights, for scripts and recovery, but **it sees only
devices without an owner**. **Keep protecting it,** and don't give it to users. [Print it](server-worker.md#1-start-the-server) with the same command as
before.

## Recovery

**If nobody can sign in,** for example because the provider is down, devices keep refreshing and people who are signed in stay signed in.

**To see every device, turn OIDC off.** Start the server without the OIDC settings and sign in with the owner token. Ownership is then ignored, so whoever
has the token sees and controls everything. The owners are kept for when you turn OIDC back on. Tell people before you do this.

**If you change the client ID, groups claim or group names,** everyone has to sign in again and keeps their devices. Linked computers have to be linked again.

### Change the provider

**With a different issuer, everyone is a new person to the server.** This includes a new realm name or Authentik slug. Their devices still belong to
their old entries, so nobody can see them, not even an admin. The devices keep refreshing meanwhile.

**Don't remove the old entries under Users yet. That deletes their devices.** Take the owners off instead, then hand the devices out again:

1. While the old provider still works, ask people to list their devices, because the server won't say whose was whose.
2. Wait until nothing is running, then stop the server, [back it up](server-worker.md#back-up) and remove the owners:

   ```sh
   docker compose stop api
   docker compose run --rm --no-deps --entrypoint sh api -c '
     cp -p /state/devices.json /state/devices.json.before-owners &&
     sed -i -E "s/,\"owner\":\"[0-9a-f]{64}\"//g" /state/devices.json'
   ```

   On Kubernetes, scale the Deployment to 0 and run the same `cp` and `sed` commands in a temporary Pod that mounts the claim's `state` folder at
   `/state` as user 65532.
3. Start the server with the new issuer, using your usual `up` command.
4. [Claim or give away](#claim-existing-devices) every device. The old entries under **Users** now show no devices, so you can remove them.

**This affects every device that has an owner,** not only the ones from the old provider. If someone has already added a device under the new issuer, give
that one back to them too. Until you finish, every admin can see these devices.

## Limits

- Two roles, and one shared library. There are no private apps or Apple Accounts for each user.
- No record of who did what.
- An admin can't see or remove one linked computer of someone else, only all of them with **Sign out everywhere**.
- An admin can't take a device back from its owner, only remove the person with all their devices.
- Roles don't change during a sign-in, and signing out at the provider doesn't sign you out here.
- One job runs at a time across all devices, so one person's install can make another wait.

[ADR 0016](adr/0016-sign-in-through-an-identity-provider.md) explains why it works this way.
