// Minimal dependency root used by examples/tutorial-mod.
// In a real project a dependencyRoot points at the DayZ / Expansion script
// directories (for example ".../DayZ Projects/scripts").

class TutorialExternalBase
{
	int m_ExternalValue;

	void TutorialExternalBase()
	{
		m_ExternalValue = 0;
	}

	int GetExternalValue()
	{
		return m_ExternalValue;
	}
}

class TutorialExternalThing extends TutorialExternalBase
{
	string m_Label;

	void DoWork(int count)
	{
		m_ExternalValue = count;
	}

	string GetLabel()
	{
		return m_Label;
	}
}

// Minimal engine-like stubs so the tutorial fixture is self-contained and does
// not need the real DayZ scripts just to resolve Class.Cast and
// CreateWidgets/FindAnyWidget.
class Class
{
	static Class Cast(Class from)
	{
		return from;
	}

	static bool CastTo(out Class to, Class from)
	{
		to = from;
		return true;
	}

	string ToString()
	{
		return "";
	}
}

class TutorialWidget
{
	TutorialWidget FindAnyWidget(string name);
}

class TutorialTextWidget extends TutorialWidget
{
	void SetText(string text);
}

class TutorialPanelWidget extends TutorialWidget
{
}

class TutorialWorkspace
{
	TutorialWidget CreateWidgets(string path);
}

class TutorialGame
{
	TutorialWorkspace GetWorkspace();
}

TutorialGame GetGame();

void Print(void value);
