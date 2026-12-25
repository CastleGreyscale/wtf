# To do

## Check in the real app

Tasks can't be fully tested in CI or the browser mock. These need a look
in WTF itself.

- [ ] **Your own tasks (`[[task]]` recipes).** Add one or two to
      config.toml, such as the GIF and Mono WAV examples in the README.
  - [ ] They show in the Tasks menu after the built-in ones, without a
        restart.
  - [ ] A recipe that takes nothing in the selection is greyed out.
  - [ ] The dialog shows the command and the output name.
  - [ ] Jobs run in the Transfers panel and the output lands where the
        dialog said.
  - [ ] A broken recipe (no `{out}`, a typo in args) says why in the
        dialog, or in the job's error.
- [ ] **Nuke reads the outputs.** Load each in a Read node: the Review,
      Editorial, Master, Archive and Realtime movies, and Frames as EXR,
      DPX, TIFF and PNG. Check the frame range, the format, the
      timecode, and that the colour looks as it does in WTF's large
      view.
- [ ] **Resolve reads the outputs**, the same set.
- [ ] **Resolve links the proxies.** Run Proxies on a folder of
      footage, then in Resolve:
  - [ ] It finds the clips in `Proxy/` by name.
  - [ ] An image sequence's proxy is found (WTF names it
        `Proxy/<prefix>.mov`, e.g. `Proxy/sh010_plate.mov`; Resolve may
        want another name).
  - [ ] Running it again skips proxies that are up to date and remakes
        stale ones.
