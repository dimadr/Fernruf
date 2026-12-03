// Стек открытых диалогов: клавиатуру и ловушку фокуса обрабатывает только верхний,
// поэтому Escape в подтверждении закрывает его, а не родительский диалог.
const stack: object[] = [];

export const dialogOpened = (token: object): void => { stack.push(token); };
export const dialogClosed = (token: object): void => {
  const index = stack.indexOf(token);
  if (index >= 0) stack.splice(index, 1);
};
export const isTopDialog = (token: object): boolean => stack[stack.length - 1] === token;
