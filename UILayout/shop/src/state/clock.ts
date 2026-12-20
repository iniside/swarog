let offset = 0;

export const clock = {
  now: () => Date.now() + offset,
  advance: (ms: number) => {
    offset += ms;
  },
  reset: () => {
    offset = 0;
  },
};

export const now = clock.now;
