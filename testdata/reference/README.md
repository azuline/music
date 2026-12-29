# Reference data of the Python implementation

This project was first written in Python and then rewritten in Rust. Before the Python
implementation was removed, it was run over the scenarios of the `*reference_test.py` files, and
what it did was recorded here. The tests hold the Rust implementation to these recordings, so that
a library which the Python implementation managed keeps behaving as it did.

- `*.json.xz` are the reports of what the Python implementation observed in a scenario.
- `*.tar.xz` are the libraries and the audio files that the Python implementation wrote.

After an intended change of behavior, record the reports again, from the current implementation:

```bash
MUSIC_RECORD_REFERENCE=1 pytest -k reference_test
```

Review the difference before committing it: `xz -dc` a report before and after, and compare the
two with `diff`. The archives cannot be recorded again, as the program that wrote them is gone.
