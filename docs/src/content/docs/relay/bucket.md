---
title: Files in a bucket
description: Keep the files of a relay in an S3 bucket.
---

Files are what grows: a thousand people who send 20 MB a day fill 600 GB in 30
days. The relay can keep them in an S3 bucket instead of its data folder, at
Amazon or anything else that speaks its protocol:

```toml title="relay.toml"
[bucket]
endpoint = "https://s3.eu-west-3.amazonaws.com"
name = "hearth-files"
region = "eu-west-3"
key = "AKIA…"
secret = "/etc/hearth/bucket-secret" # a file with the secret of the key
```

- **All the relays of a service** use the same bucket. A file is then in one
  place rather than on two of them.
- **The key** needs to list the bucket, and to read, write and delete objects
  in it. Nothing else should have access: give Hearth a bucket of its own,
  closed to the public.
- **What it holds** is encrypted by the apps. The provider sees the size of
  each file and when it is sent and fetched, but only from the relays: not by
  whom.
- **Files that are over** are deleted by the relays, a whole day at a time, up
  to a day after `files.keep`. A lifecycle rule on the bucket can do it too, a
  little later, in case the relays are stopped.
- **`files.storage`** is then only the space in the data folder for files on
  their way to the bucket. What the bucket may hold has no limit but
  `files.daily_upload` for each person: watch its size and its cost at the
  provider, transfers included.
- Files sent before stay in the data folder until they are over.
