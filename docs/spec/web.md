# Web viewer

The web viewer lets people sign in through GitHub in a browser, browse the stores they may read, and listen to recordings. It is a [frosh](https://github.com/necessary-nu/frosh) app that `blobby-server` serves beside the API. It renders on the server and ships no WASM.

## Serving

> [spec:blobby:def:web]
> `server::app(state)` is the whole server: the API under `/api/v1` and the viewer at every other path, behind one trapezia `SessionMiddleware`. The CLI presents its session as a bearer token and the browser as the `__Host-blobby-session` cookie, and both find the same sessions. `BrowserLogin` is GitHub's web login as `Login` uses it: `start` answers the address to send the browser to for a binding and a context, and `finish` answers the GitHub user and the context. trapezia's `GitHubOAuth` implements it.

## Signing in and out

> [spec:blobby:req:web.login.start]
> `GET /auth/github` MUST draw a 32-byte binding from the operating system's random number generator, set it as the `__Host-blobby-login` cookie (`Secure`, `HttpOnly`, `SameSite=Lax`, `Path=/`, `Max-Age=600`), start the GitHub login bound to it, and redirect with 303 to the address `BrowserLogin::start` answers. A `return_to` query parameter that is a local path, one starting with a single `/`, MUST ride along as the login's context; any other value MUST be dropped.

> [spec:blobby:req:web.login.finish+1]
> `GET /auth/github/callback` MUST finish the login with the `state` and `code` GitHub sent and the binding cookie, then sign the GitHub user in as `Login::exchange` does, refusing someone in neither team, and write a `login` audit row. On success it MUST set the session cookie `__Host-blobby-session` (`Secure`, `HttpOnly`, `SameSite=Lax`, `Path=/`, lasting as long as the session), clear the binding cookie, and redirect with 303 to the login's context, or else to `/`. On failure it MUST set no session cookie and answer an error page: 400 for a login that did not complete, 403 for someone in neither team, 409 for a GitHub login that is already another blobby user's name, and 503 when a dependency failed.

> [spec:blobby:req:web.logout]
> `POST /auth/logout` MUST end the session the cookie names, clear the cookie, and redirect with 303 to `/`. It MUST refuse with 403 a request whose `Origin` or `Sec-Fetch-Site` header shows that another site sent it.

## Pages

> [spec:blobby:req:web.home+1]
> `GET /` MUST offer someone signed out a link to sign in with GitHub. To someone signed in, it MUST show their GitHub login, a button to sign out, and the stores they may read, each linking to `/stores/<store>`. To an admin it MUST also offer a form that creates a store.

> [spec:blobby:req:web.stores.create]
> `POST /stores`, with the new store's name as the form field `store`, MUST refuse with 403 a request whose `Origin` or `Sec-Fetch-Site` header shows that another site sent it, redirect someone signed out to `/auth/github`, and answer an error page with 403 to someone who is not an admin, 400 for a name that is not a `StoreName`, 409 for a store that already exists, and 503 when a dependency failed. Otherwise it MUST create the store as `POST api/v1/stores` does, audit row first, and redirect with 303 to `/stores/<store>`.

> [spec:blobby:req:web.stores.remove]
> The top of a store that holds nothing MUST offer an admin a button that removes the store. `POST /stores/<store>/remove` MUST refuse a cross-site request and someone signed out as `POST /stores` does, and answer an error page with 403 to someone who is not an admin, 404 for a store that does not exist, 409 while the store holds any file, and 503 when a dependency failed. Otherwise it MUST remove the store as `DELETE api/v1/stores/<store>` does, audit row first, and redirect with 303 to `/`.

> [spec:blobby:req:web.browse+2]
> `GET /stores/<store>` lists the top of a store, and `GET /stores/<store>/<folder>` a folder in it, `<folder>` being its blob path with each segment percent-encoded and an optional trailing `/`. Both MUST redirect someone signed out with 303 to `/auth/github`, with the page's path and query as `return_to`. To someone signed in they MUST answer an error page with 404 for a store that does not exist or a named folder that holds nothing, 403 when they may not read the store, 400 for a folder that is not a valid `BlobPath`, and 503 when GitHub or storage fails. Otherwise they MUST list one page of what lies directly below the folder through a read link the server signs for itself and never shows: each deeper folder linking to its own listing, each file with its size and BLAKE3 hash, and a link to each folder above. When there is a next page, they MUST link to it with the storage marker as the `page` query parameter, marked `aria-current="false"`: it shares the listing's path, which would otherwise mark it as the current page.

> [spec:blobby:req:web.playback+2]
> `GET /files/<store>/<path>`, `<path>` being the blob path with each segment percent-encoded, MUST treat someone signed out, a store that does not exist, and a store the caller may not read as a store's listing does, and MUST answer 400 for a path that is not a valid `BlobPath`. Otherwise it MUST write a `read_link` audit row naming the store and path, then redirect with 303 and `Cache-Control: no-store` to a read link for that one blob that lasts the configured link lifetime. When the row cannot be written it MUST answer 503 and give no link. A listing MUST link each file whose name is a valid `BlobPath` to this address, and give each file whose content type is `audio/...` a player whose source is this address and which loads nothing until it is played.

## Look

> [spec:blobby:req:web.theme+1]
> The viewer MUST draw its pages with the components of ndesign's Dioxus package in the `borealium` theme, exported by `ndesign export` into `vendor/ndesign-dioxus` and built without its `dx-assets` and `markdown` features, and lay them out as ndesign's dashboard recipe does: a title row under the navigation bar, `Stat` cards in a `Grid` for what a folder holds, and `Table`s for stores, folders and files, whose less needed columns drop out on narrow screens. It MUST serve that package's stylesheets and fonts from the server binary, below `/assets/ndesign/`, and its own page stylesheet, which styles only the document around ndesign's `Screen` and blobby's own elements, below `/assets/blobby/`, and link the stylesheets through frosh's fingerprinted URLs, so a page loads nothing from another site.
