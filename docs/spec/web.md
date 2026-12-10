# Web viewer

The web viewer lets people sign in through GitHub in a browser, browse the stores they may read, and listen to recordings. It is a [frosh](https://github.com/necessary-nu/frosh) app that `blobby-server` serves beside the API. It renders on the server and ships no WASM.

## Serving

> [spec:blobby:def:web]
> `server::app(state)` is the whole server: the API under `/api/v1` and the viewer at every other path, behind one trapezia `SessionMiddleware`. The CLI presents its session as a bearer token and the browser as the `__Host-blobby-session` cookie, and both find the same sessions. `BrowserLogin` is GitHub's web login as `Login` uses it: `start` answers the address to send the browser to for a binding and a context, and `finish` answers the GitHub user and the context. trapezia's `GitHubOAuth` implements it.

## Signing in and out

> [spec:blobby:req:web.login.start]
> `GET /auth/github` MUST draw a 32-byte binding from the operating system's random number generator, set it as the `__Host-blobby-login` cookie (`Secure`, `HttpOnly`, `SameSite=Lax`, `Path=/`, `Max-Age=600`), start the GitHub login bound to it, and redirect with 303 to the address `BrowserLogin::start` answers. A `return_to` query parameter that is a local path, one starting with a single `/`, MUST ride along as the login's context; any other value MUST be dropped.

> [spec:blobby:req:web.login.finish]
> `GET /auth/github/callback` MUST finish the login with the `state` and `code` GitHub sent and the binding cookie, then sign the GitHub user in as `Login::exchange` does, refusing someone who may use no store, and write a `login` audit row. On success it MUST set the session cookie `__Host-blobby-session` (`Secure`, `HttpOnly`, `SameSite=Lax`, `Path=/`, lasting as long as the session), clear the binding cookie, and redirect with 303 to the login's context, or else to `/`. On failure it MUST set no session cookie and answer an error page: 400 for a login that did not complete, 403 for someone who may use no store, 409 for a GitHub login that is already another blobby user's name, and 503 when a dependency failed.

> [spec:blobby:req:web.logout]
> `POST /auth/logout` MUST end the session the cookie names, clear the cookie, and redirect with 303 to `/`. It MUST refuse with 403 a request whose `Origin` or `Sec-Fetch-Site` header shows that another site sent it.

## Pages

> [spec:blobby:req:web.home]
> `GET /` MUST offer someone signed out a link to sign in with GitHub. To someone signed in, it MUST show their GitHub login, a button to sign out, and the stores they may read, each linking to `/stores/<store>`.

> [spec:blobby:req:web.browse]
> `GET /stores/<store>` MUST redirect someone signed out with 303 to `/auth/github`, with the page's path and query as `return_to`. To someone signed in it MUST answer an error page with 404 for a store that is not configured, 403 when they may not read it, 400 for a `prefix` query parameter that is not a valid `BlobPath`, and 503 when GitHub or storage fails. Otherwise it MUST list one page of what lies directly below the folder `prefix` names, or at the top of the store without one, through a read link the server signs for itself and never shows. The page MUST link each deeper folder to its own listing, show each file with its size and BLAKE3 hash, link each folder above, and link the next page, when there is one, with the storage marker as the `page` query parameter.

> [spec:blobby:req:web.playback]
> `GET /stores/<store>/files/<path>` MUST treat someone signed out, a store that is not configured, and a store the caller may not read as `GET /stores/<store>` does, and MUST answer 400 for a path that is not a valid `BlobPath`. Otherwise it MUST write a `read_link` audit row naming the store and path, then redirect with 303 and `Cache-Control: no-store` to a read link for that one blob that lasts the configured link lifetime. When the row cannot be written it MUST answer 503 and give no link. A store's listing MUST link each file whose name is a valid `BlobPath` to this address, and give each file whose content type is `audio/...` a player whose source is this address and which loads nothing until it is played.
