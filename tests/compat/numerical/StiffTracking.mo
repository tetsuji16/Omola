model StiffTracking "Two coupled modes with a 1000:1 time-scale ratio"
  Real slow(start=1, fixed=true);
  Real fast(start=0, fixed=true);
equation
  der(slow) = -slow;
  der(fast) = -1000 * fast + 999 * slow;
end StiffTracking;
