# lead: production install (the bnt repository. After the merge)

Read this in the install and installed phases of `bnt next`. For the steps (approval, the commands, each exit code, when to stop), read `bnt help install` and `bnt help installed`. The core is `lead.md`.

- The lead who merged (you) runs it. Do not make the banto run it, and do not ask the banto to
- The info after installing is one info with the installed version, the previous version, and the results of `version`, `doctor` and `status --brief` that the install showed (command names and versions stay as they are). If it skipped, the `bnt self install: skip <hash>` line and the version that had it
- If the install prints `Next: the bnt plugin hooks changed`, tell in the same info, in the User language, that the user restarts the running banto or runs /reload-plugins in it, because until then it has no bnt hooks. Only the user does this, on the Mac; the lead and the banto do not
