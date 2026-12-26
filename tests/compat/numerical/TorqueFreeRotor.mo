// SPDX-License-Identifier: MIT
model TorqueFreeRotor
  inner Modelica.Mechanics.MultiBody.World world(
    gravityType=Modelica.Mechanics.MultiBody.Types.GravityTypes.NoGravity);
  Modelica.Mechanics.MultiBody.Joints.Revolute joint(
    n={0,0,1}, phi(start=0.2, fixed=true), w(start=1.5, fixed=true));
  Modelica.Mechanics.MultiBody.Parts.FixedTranslation arm(r={0.4,0,0});
  Modelica.Mechanics.MultiBody.Parts.Body body(
    m=2, r_CM={0,0,0}, I_11=0.03, I_22=0.04, I_33=0.05);
  output Real angle(unit="rad")=joint.phi;
  output Real angularSpeed(unit="rad/s")=joint.w;
  output Real positionX(unit="m")=body.r_0[1];
  output Real positionY(unit="m")=body.r_0[2];
  output Real positionZ(unit="m")=body.r_0[3];
  output Real velocityX(unit="m/s")=der(positionX);
  output Real velocityY(unit="m/s")=der(positionY);
equation
  connect(world.frame_b,joint.frame_a);
  connect(joint.frame_b,arm.frame_a);
  connect(arm.frame_b,body.frame_a);
end TorqueFreeRotor;
