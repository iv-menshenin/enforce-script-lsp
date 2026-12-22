// Deliberately broken code used by the tutorial to verify diagnostics.
// Expected diagnostics are listed in TUTORIAL.md.

class TutorialBroken
{
	void Test()
	{
		int ia = 7;
		int ib = 3;
		float phase = 0.0;

		// 1) '%' in a float context -> engine compiler error.
		phase = ia % ib;

		// 2) compound assignment to a vector component is rejected by the engine.
		vector dir = "1 0 0";
		dir[0] += 1;

		// 3) bitwise compound assignment on float triggers an engine ICE.
		float weight = 1.5;
		weight &= 1;

		// 4) undefined member on a known class.
		TutorialBase base = new TutorialBase();
		base.MissingMethod();

		// 5) lint warning: array.Remove(0) is a swap-remove.
		array<string> queue = new array<string>();
		queue.Insert("first");
		queue.Remove(0);

		// 6) resolved via dependencyRoots: incompatible argument type.
		TutorialExternalThing thing = new TutorialExternalThing();
		thing.DoWork("wrong");
	}

#ifdef SERVER
	void ServerOnly()
	{
		// Only active with the "server" defines profile (SERVER define).
		float serverPhase = 0.0;
		serverPhase = 7 % 3;
	}
#endif
}

void TutorialMissingSemicolon()
{
	int missing = 1
}
