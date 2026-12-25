In the same JSON object include a mandatory "tests" array of 1-12 deterministic cases. Include normal and boundary examples. Each case has exactly these fields:
{"name":"case label","files":{"input.txt":"sample"},"inputs":["answer"],"expected":2,"writes":{"output.txt":"2"},"output":["printed text"]}
Use synthetic UTF-8 files with relative paths, sequential io.ask answers, exact JSON return value in expected, exact final contents of every written file in writes, and exact io.print strings in output. Use {} or [] when unused. No network or AI in tests. Never include executable test code.
