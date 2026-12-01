"""One-shot English to Simplified Chinese translation over UTF-8 stdin/stdout."""

import os
import re
import sys
import warnings
from itertools import islice
from pathlib import Path


def translate(text):
    # Relative model paths also work with C++ loaders on non-ASCII Windows paths.
    root = Path(__file__).resolve().parent
    os.chdir(root)
    native = root / "packages" / "ctranslate2"
    with os.add_dll_directory(str(native)):
        from ctranslate2._ext import Translator
        from sentencepiece import SentencePieceProcessor
        with warnings.catch_warnings():
            # pySBD 0.3.4 uses ordinary string literals in some regex rules.
            warnings.simplefilter("ignore", SyntaxWarning)
            from pysbd import Segmenter

        tokenizer = SentencePieceProcessor(model_proto=Path("model/sentencepiece.model").read_bytes())
        translator = Translator("model", device="cpu", compute_type="int8", inter_threads=1, intra_threads=2)
        segmenter = Segmenter(language="en", clean=False)
        lines = text.splitlines()
        translated = [[] for _ in lines]

        def segments():
            for line_number, line in enumerate(lines):
                for sentence in segmenter.segment(line) if line.strip() else ():
                    pieces = tokenizer.encode(sentence.strip(), out_type=str)
                    # The encoder is trained on short segments. Bound even an
                    # OCR line with missing punctuation without dropping tokens.
                    ending = re.search(r"([.!?])[\"'”’)]*\s*$", sentence)
                    for offset in range(0, len(pieces), 120):
                        last = offset + 120 >= len(pieces)
                        yield line_number, pieces[offset:offset + 120], ending[1] if last and ending else ""

        pending = iter(segments())
        while batch := list(islice(pending, 8)):
            results = translator.translate_batch(
                [pieces for _, pieces, _ in batch],
                beam_size=4, length_penalty=0.2, replace_unknowns=True,
                max_decoding_length=256,
            )
            for (line_number, _, source_ending), result in zip(batch, results):
                tokens = result.hypotheses[0]
                # The model uses its source-side SentencePiece vocabulary.
                # Join target pieces as text so all target-only symbols survive.
                line = "".join(tokens).replace("▁", " ").strip()
                # The model can omit the period. Keep adjacent sentences apart.
                if line and source_ending:
                    chinese_marks = {".": "。", "?": "？", "!": "！"}
                    if line[-1] in chinese_marks:
                        line = line[:-1] + chinese_marks[line[-1]]
                    elif line[-1] not in "。！？…；：;:\")”’":
                        line += chinese_marks[source_ending]
                translated[line_number].append(line)
        return "\n".join("".join(sentences) for sentences in translated)


if __name__ == "__main__":
    try:
        source = sys.stdin.buffer.read().decode("utf-8")
        result = translate(source)
        sys.stdout.buffer.write(result.encode("utf-8"))
    except Exception as error:
        sys.stderr.buffer.write((str(error) + "\n").encode("utf-8", errors="replace"))
        sys.exit(1)
