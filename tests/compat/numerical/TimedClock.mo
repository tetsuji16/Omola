model TimedClock "A timed discrete counter with a continuous integral"
  output Integer ticks(start=0, fixed=true);
  output Real x(start=0, fixed=true);
equation
  when sample(0.125, 0.25) then
    ticks = pre(ticks) + 1;
  end when;
  der(x) = 1 + ticks;
end TimedClock;
