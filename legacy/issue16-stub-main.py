import os
import sys

print("ARGV:", sys.argv)
with open(os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
                       "elevated-marker.txt"), "w", encoding="utf-8") as handle:
    handle.write(f"elevated ok argv={sys.argv}\n")