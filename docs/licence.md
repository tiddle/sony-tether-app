# Sony's licence: what it permits and what it requires

Summary of the **Camera Remote SDK License Agreement** (v2.02.00), read on
2026-11-30. This is a working summary for the project, not legal advice, and not a
substitute for the agreement itself. The original ships as
`Camera_Remote_SDK_Readme_v2.02.00.pdf` inside Sony's SDK download.

## The answer to the question we kept asking

**You may distribute Sony's runtime libraries as part of your application.** The
grant says so explicitly, in the section headed *Grant of License*:

> (ii) incorporate a binary form of the library file in the SOFTWARE into the
> APPLICATION SOFTWARE in an inseparable way and distribute the APPLICATION SOFTWARE
> to any third parties; and

> (iii) grant the third parties to whom you distribute the APPLICATION SOFTWARE …
> a license to copy and use the APPLICATION SOFTWARE, solely for the purposes to
> remotely control or use the DEVICE in a normal usage.

So bundling was never the problem. Publishing the SDK **as an SDK** is.

| | |
|---|---|
| Ship the runtime binaries inside your application | **Permitted**, with the obligations below |
| Ship the headers, samples, documentation or import library as a development kit | **Not permitted** — this is the redistribution the agreement forbids |
| Let users point at their own copy | Permitted, and it carries no obligations at all |

## What we must do

These are conditions on distribution, and two of them are consent steps aimed at
end users. They are why the app has a first-run notice screen.

1. **Tell end users the camera leaves its manufacturer warranty.** The agreement
   requires explaining to and obtaining consent from end users that once a camera is
   used or controlled through the application, it will be outside the
   manufacturer's warranty Sony specifies for it. (Consumers in some jurisdictions
   have statutory rights that cannot be excluded; the agreement lists them.)
2. **Tell end users about the prohibited uses.** The same explain-and-obtain-consent
   duty applies to the prohibited-use section: no designing, developing,
   manufacturing, customising, using, installing, inspecting or storing of arms; no
   transporting explosives or chemical or biological weapons; no military
   intelligence, surveillance or reconnaissance.
3. **Do not claim Sony made your app.** Do not represent, or let users believe, that
   Sony or its affiliates are the owner, licensor, creator or developer of the
   application.
4. **Support your own users.** Provide end-user support yourself, at your own cost,
   and do not suggest Sony will.
5. **Do not remove or alter Sony's notices or trademarks**, and do not separate
   individual components of the SDK unless authorised.
6. **Do not reverse engineer or modify the SDK.** Writing a shim that calls the
   documented API is neither.
7. **Keep up with SDK releases.** If Sony releases an update, you are required to use
   it to modify your application, per their instructions. This is an obligation, not
   an invitation.
8. **Comply with export regulations**, and do not use any of it for high-risk
   activities (nuclear, aircraft, medical, weapons).

## The sharp edges

Worth knowing before investing much, because they are asymmetric:

- **Termination is broad.** Sony may terminate if you fail to comply with a material
  term, and also at its sole discretion in categories including a security
  vulnerability, the application not functioning fully, an intellectual-property
  claim, or the application "creating a negative user experience". On termination you
  must stop using the SDK and destroy copies **within two weeks**, and certify that
  on request. Losing access means losing the ability to rebuild the shim.
- **Governing law is Japan**, exclusive venue the Tokyo District Court.
- **You indemnify Sony**, and Sony's aggregate liability is capped at the greater of
  what you paid or one million yen.
- **Sony may amend the terms** by posting notice; continuing to use the SDK counts as
  acceptance.
- **No trademark licence** is granted by the code licence. Use "works with Sony"
  wording, never put Sony in the product name.

## The notice screen

![The first-run notices](screenshot-notices.png)

Shown once, before anything else is usable, and stored as `notices_accepted` in
`tether.toml`.

## What this means for this project

- **Bundling is allowed**, so `cargo xtask release --bundle-sdk` is a legitimate
  thing to publish, and the CI job no longer refuses to bundle on a public
  repository. What CI cannot check is that the notices ship with it, which is why
  they are in the app itself rather than in a document.
- **The first-run notice screen is a licence obligation**, not a courtesy. It must be
  present in any build distributed to other people. `NOTICES_VERSION` in
  `camera_core::config` exists so that changing the notices re-prompts everyone.
- **Never bundle the headers, samples or documentation.** The packager copies the
  runtime files listed in its manifest and nothing else. Reviewers should reject any
  patch that adds more.
- **Product naming** stays free of "Sony". See `README.md`.
