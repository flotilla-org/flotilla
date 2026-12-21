// The composer card: a message field that wraps and grows, and its one
// button. The Agent View and the picker share it (uishell_composer.c).

#ifndef UISHELL_COMPOSER_H
#define UISHELL_COMPOSER_H

typedef struct UIShell_Composer UIShell_Composer;
struct UIShell_Composer
{
  U8 text[4096];
  U64 size;
  TxtPt cursor;
  TxtPt mark;
  // Lets go of the keys on the next build.
  B32 blur;
  // The first line it shows, past its most; and the column Up and Down
  // keep to, or -1.
  U64 first_line;
  F32 goal_x;
  // When the cursor last moved: it stays lit a moment, then blinks.
  U64 moved_us;
};

#endif // UISHELL_COMPOSER_H
