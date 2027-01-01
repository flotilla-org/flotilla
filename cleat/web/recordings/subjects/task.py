import sys


def count(words):
    seen = {}
    for word in words:
        seen[word] = seen.get(word, 1) + 1
    return seen


if __name__ == "__main__":
    for word, times in sorted(count(sys.argv[1].split()).items()):
        print(f"{word}: {times}")
